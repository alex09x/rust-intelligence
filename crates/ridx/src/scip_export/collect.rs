/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What an export takes from the index: the files, a symbol for each definition, and the names written in each file.

use super::relations::Relation;
use super::source::Source;
use super::symbols::{last_name, symbol, Package, Symbols};
use crate::lsp::intelligence::hover_render::declaration_at;
use ridx_format::{canonicalize_best_effort, item_path, normalized_source_hash, DefEntry, DefKind, RefEntry, WorkspaceIndex};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A name in a file: its position in the index (1-based line, column, end line, end column) and its symbol.
pub(super) type Use = (u32, u32, u32, u32, u32);

/// A field of a tuple struct or a tuple variant: file, path of the type, number, and place of the type. One path can have several types: `struct Pair(u8);`
/// in two blocks of a function.
type TupleField<'a> = (u32, &'a str, u16, (u32, u32));

/// The items at a place (file, line, column): the path and the symbol of each.
pub(super) type Places<'a> = HashMap<(u32, u32, u32), Vec<(&'a str, u32)>>;
/// The names each name of an import stands for.
type Renames = HashMap<String, HashSet<String>>;

pub(super) struct File {
    /// Relative to the exported directory, with `/`.
    pub name: String,
    pub source: Source,
    hash: u64,
    pub definitions: Vec<(u32, u32, u32)>,
    /// The fields of its tuple structs and tuple variants, which have no name there.
    pub tuple_fields: BTreeSet<u32>,
    pub uses: HashSet<Use>,
    /// Position of a local's use, and of the binding it names.
    pub locals: HashSet<((u32, u32), (u32, u32))>,
    /// The type the index has for a binding, by its position.
    pub local_types: HashMap<(u32, u32), String>,
}

/// What `SymbolInformation` says of a symbol.
pub(super) struct Info {
    pub name: String,
    pub kind: DefKind,
    pub of_trait: bool,
    pub takes_self: bool,
    pub external: bool,
    /// The declaration as the hover shows it (`fn total(side: Side) -> u32`), for an item of the exported directory.
    pub signature: Option<String>,
}

struct Definition<'a> {
    file: u32,
    line: u32,
    col: u32,
    path: &'a str,
    name: &'a str,
    kind: DefKind,
    signature: &'a str,
    reader: usize,
    /// Its number among the definitions of the reader.
    index: u32,
    /// The source has the name there; else a macro made the item and its place is the macro's call.
    named: bool,
}

pub(super) struct Collected {
    pub files: Vec<File>,
    pub symbols: Symbols,
    pub infos: HashMap<u32, Info>,
    pub relations: HashMap<u32, BTreeSet<Relation>>,
    /// Files whose text on disk is not the one the index read, or cannot be read.
    pub changed: BTreeSet<String>,
    /// Crates the index has only as another target or other features compiled them: they do not compile for its own.
    pub other: BTreeSet<String>,
}

pub(super) struct Collector<'a> {
    pub(super) ws: &'a WorkspaceIndex,
    root: PathBuf,
    by_path: HashMap<PathBuf, Option<u32>>,
    /// Where a file name of a reader leads.
    resolved: HashMap<(usize, &'a str), Option<u32>>,
    packages: HashMap<usize, Package>,
    /// The kinds of the items of a dependency, by path.
    kinds: HashMap<usize, HashMap<&'a str, DefKind>>,
    tuples: BTreeMap<TupleField<'a>, u32>,
    pub(super) out: Collected,
}

/// Definitions that are no symbols of their own: imports, implementations, type parameters (locals here) and the like.
fn has_symbol(kind: DefKind) -> bool {
    use DefKind::*;
    matches!(kind, Mod | Struct | Union | Enum | Variant | Trait | TyAlias | ForeignTy | TraitAlias | AssocTy | Fn | Const | Static | AssocFn | AssocConst | Macro | Field)
}

fn is_local(kind: DefKind) -> bool {
    matches!(kind, DefKind::Local | DefKind::TyParam | DefKind::ConstParam)
}

fn bare(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `decl`, a declaration as the hover shows it, declares `name`. The hover reads the first item that starts on
/// the line, so for `fn first(second: u32) {} fn second() {}` it gives `second` the declaration of `first`.
fn declares(decl: &str, kind: DefKind, name: &str) -> bool {
    // A method of a generic `impl` has the `impl` on the line above, where `impl<const N: usize>` would name `N`.
    let is_impl = |line: &&str| line.strip_prefix("impl").is_some_and(|rest| !rest.starts_with(is_word_char));
    let decl = decl.lines().skip_while(is_impl).collect::<Vec<_>>().join("\n");
    let tokens = ridx_syntax::lex(&decl);
    let mut words = tokens.iter().filter(|t| !t.is_trivia()).map(|t| t.text(&decl)).peekable();
    if words.next_if_eq(&"pub").is_some() && words.next_if_eq(&"(").is_some() {
        words.find(|&word| word == ")");
    }
    // Match the introducing keyword for this kind. In `const unsafe extern "C" fn safe`, only `fn` introduces the name.
    let declared = match kind {
        DefKind::Field | DefKind::Variant | DefKind::VariantCtor => words.next(),
        _ => {
            let keyword = match kind {
                DefKind::Fn | DefKind::AssocFn => "fn",
                DefKind::Struct => "struct",
                DefKind::Union => "union",
                DefKind::Enum => "enum",
                DefKind::Trait | DefKind::TraitAlias => "trait",
                DefKind::TyAlias | DefKind::AssocTy => "type",
                DefKind::Const | DefKind::AssocConst => "const",
                DefKind::Static => "static",
                _ => return false,
            };
            // Never match a nested keyword such as the const parameter in `fn f<const N: usize>()`.
            let qualifier = |word: &str| matches!(word, "async" | "const" | "unsafe" | "extern" | "safe" | "auto" | "default") || word.contains('"');
            let introducer = words.find(|&word| word == keyword || !qualifier(word));
            if introducer != Some(keyword) {
                return false;
            }
            match words.next() {
                Some("mut") if kind == DefKind::Static => words.next(),
                word => word,
            }
        }
    };
    declared.is_some_and(|word| bare(word) == bare(name))
}

/// The item of a place that a target calls `path`: a file several targets compile has the path only one of them gives.
pub(super) fn item_named(items: &[(&str, u32)], path: &str, name: &str) -> Option<u32> {
    items.iter().find(|(p, _)| *p == path).or_else(|| items.iter().find(|(p, _)| last_name(p) == name)).map(|(_, id)| *id)
}

/// Whether imports give `original` the name `written`, one rename after another (`use a as b;` here, `use b as c;` there).
fn renamed_from(renames: &Renames, written: &str, original: &str) -> bool {
    let (mut seen, mut next) = (HashSet::from([written]), vec![written]);
    while let Some(of) = next.pop().map(|name| renames.get(name)) {
        if of.is_some_and(|of| of.contains(original)) {
            return true;
        }
        next.extend(of.into_iter().flatten().map(String::as_str).filter(|name| seen.insert(name)));
    }
    false
}

impl<'a> Collector<'a> {
    pub fn new(ws: &'a WorkspaceIndex, root: &Path) -> Self {
        let out = Collected { files: Vec::new(), symbols: Symbols::default(), infos: HashMap::new(), relations: HashMap::new(), changed: BTreeSet::new(), other: BTreeSet::new() };
        Self {
            ws,
            root: canonicalize_best_effort(root),
            by_path: HashMap::new(),
            resolved: HashMap::new(),
            packages: HashMap::new(),
            kinds: HashMap::new(),
            tuples: BTreeMap::new(),
            out,
        }
    }

    pub fn collect(mut self) -> Collected {
        let ws = self.ws;
        let (other, own): (Vec<usize>, Vec<usize>) =
            (0..ws.readers().len()).filter(|&i| !ws.is_reader_dependency(i)).partition(|&i| sidecar(ws, i).is_some_and(|s| s.get("kept_from").is_some()));
        self.out.other = other.into_iter().map(|i| ws.readers()[i].crate_name().to_string()).collect();
        let definitions = self.definitions(&own);
        let places = self.symbols(&definitions);
        self.tuple_fields(&definitions, &places);
        let mut renames = HashMap::new();
        for f in &self.out.files {
            f.source.renames(&mut renames);
        }
        for &i in &own {
            for r in ws.readers()[i].references() {
                self.reference(i, r, &places, &renames);
            }
        }
        self.relations(&own, &places);
        self.out
    }

    /// The exported file a name of reader `i` stands for, when its text on disk is the one the index read.
    pub(super) fn file(&mut self, i: usize, id: u32) -> Option<u32> {
        let reader = &self.ws.readers()[i];
        let hash = reader.file_source_hash(id);
        let file = self.locate(i, reader.get_file(id), hash)?;
        let f = &self.out.files[file as usize];
        if hash != 0 && f.hash != hash {
            self.out.changed.insert(f.name.clone());
            return None;
        }
        Some(file)
    }

    /// A file name of reader `i`: absolute, or relative to where the compiler ran. That is the workspace, which may be
    /// above the exported directory; the text of hash `hash` tells apart files of one relative name.
    fn locate(&mut self, i: usize, name: &'a str, hash: u64) -> Option<u32> {
        if let Some(&known) = self.resolved.get(&(i, name)) {
            return known;
        }
        // An absolute name joined to a base is that name.
        let mut candidates = vec![self.root.join(name)];
        candidates.extend(self.ws.workspace_root().map(|b| b.join(name)));
        candidates.extend(self.ws.source_root_at(i).into_iter().flat_map(Path::ancestors).map(|b| b.join(name)));
        let mut found = None;
        for path in candidates.into_iter().filter(|p| p.is_file()).map(|p| canonicalize_best_effort(&p)) {
            let file = self.load(path);
            let same = file.is_some_and(|f| hash != 0 && self.out.files[f as usize].hash == hash);
            if same || found.is_none() {
                found = Some(file);
            }
            if same {
                break;
            }
        }
        let found = found.flatten();
        self.resolved.insert((i, name), found);
        found
    }

    /// The file at `path`, when it is a source of the exported directory.
    fn load(&mut self, path: PathBuf) -> Option<u32> {
        if let Some(&known) = self.by_path.get(&path) {
            return known;
        }
        let relative = path.strip_prefix(&self.root).ok().filter(|r| !r.starts_with("target"));
        let file = relative.and_then(|r| {
            let name = r.iter().map(|s| s.to_string_lossy()).collect::<Vec<_>>().join("/");
            let Ok(text) = std::fs::read_to_string(&path) else {
                self.out.changed.insert(name);
                return None;
            };
            let hash = normalized_source_hash(text.as_bytes());
            self.out.files.push(File {
                name,
                source: Source::new(text),
                hash,
                definitions: Vec::new(),
                tuple_fields: BTreeSet::new(),
                uses: HashSet::new(),
                locals: HashSet::new(),
                local_types: HashMap::new(),
            });
            Some(self.out.files.len() as u32 - 1)
        });
        self.by_path.insert(path, file);
        file
    }

    fn definitions(&mut self, own: &[usize]) -> Vec<Definition<'a>> {
        let ws = self.ws;
        let mut out = Vec::new();
        for &i in own {
            let reader = &ws.readers()[i];
            for (index, d) in (0..).zip(reader.definitions()) {
                let (kind, span, path) = (DefKind::from(d.kind), d.span(), reader.get_str(d.path_offset()));
                if !has_symbol(kind) || d.is_reexport() || path.is_empty() {
                    continue;
                }
                let Some(file) = self.file(i, span.file_id()) else { continue };
                let source = &self.out.files[file as usize].source;
                let name = reader.get_str(d.name_offset());
                let written = source.range(span.start_line(), span.start_col(), span.end_line(), span.end_col()).map(|r| &source.text[r]);
                let named = written.is_some_and(|w| bare(w) == bare(name));
                let signature = reader.get_str(d.sig_offset());
                out.push(Definition { file, line: span.start_line(), col: span.start_col(), path, name, kind, signature, reader: i, index, named });
            }
        }
        // The order of the shards has no part in the names given.
        let files = &self.out.files;
        out.sort_by(|a, b| {
            let key = |d: &Definition<'a>| (d.line, d.col, d.path.len(), d.path);
            files[a.file as usize].name.cmp(&files[b.file as usize].name).then_with(|| key(a).cmp(&key(b)))
        });
        out
    }

    /// Gives each item its symbol, and returns them by place.
    fn symbols(&mut self, definitions: &[Definition<'a>]) -> Places<'a> {
        let ws = self.ws;
        let mut kinds: HashMap<&str, HashMap<&str, DefKind>> = HashMap::new();
        for d in definitions {
            let krate = ws.readers()[d.reader].crate_name();
            kinds.entry(krate).or_default().entry(item_path::to_root(d.path, krate)).or_insert(d.kind);
        }
        let mut places: Places<'a> = HashMap::new();
        for d in definitions {
            let krate = ws.readers()[d.reader].crate_name();
            let at = places.entry((d.file, d.line, d.col)).or_default();
            // A file several targets compile has one item for all of them, whatever each calls it.
            if at.iter().any(|(path, _)| *path == d.path || d.named && last_name(path) == bare(d.name)) {
                continue;
            }
            let kind_of = |path: &str| kinds.get(krate).and_then(|k| k.get(path)).copied();
            let package = self.packages.entry(d.reader).or_insert_with(|| package(ws, d.reader));
            let id = self.out.symbols.unique(symbol(package, krate, d.path, d.kind, kind_of), krate);
            let of_trait = item_path::to_root(d.path, krate).rsplit_once("::").is_some_and(|(owner, _)| kind_of(owner) == Some(DefKind::Trait));
            let source = &self.out.files[d.file as usize].source;
            let signature = source
                .line_start(d.line)
                .filter(|_| d.named)
                .and_then(|start| declaration_at(d.kind, d.name, (start, d.col), &source.text, None))
                .filter(|decl| declares(decl, d.kind, d.name));
            let info = Info { name: bare(d.name).to_string(), kind: d.kind, of_trait, takes_self: d.signature.contains("self"), external: false, signature };
            self.out.infos.insert(id, info);
            at.push((d.path, id));
            if d.named {
                self.out.files[d.file as usize].definitions.push((d.line, d.col, id));
            }
        }
        places
    }

    /// Gives each field of a tuple struct or a tuple variant its symbol, that of the type with the number of the field. The index has no definition of one.
    fn tuple_fields(&mut self, definitions: &[Definition<'a>], places: &Places<'a>) {
        let ws = self.ws;
        for d in definitions.iter().filter(|d| matches!(d.kind, DefKind::Struct | DefKind::Variant)) {
            let Some(of) = places.get(&(d.file, d.line, d.col)).and_then(|items| item_named(items, d.path, bare(d.name))) else { continue };
            for field in ws.readers()[d.reader].fields_for_owner(d.index).filter(|f| f.is_tuple_field()) {
                let symbol = format!("{}{}.", self.out.symbols.list[of as usize], field.name);
                let id = self.out.symbols.shared(symbol);
                let info = Info { name: field.name.to_string(), kind: DefKind::Field, of_trait: false, takes_self: false, external: false, signature: None };
                self.out.infos.insert(id, info);
                self.out.files[d.file as usize].tuple_fields.insert(id);
                self.tuples.insert((d.file, d.path, field.field_idx, (d.line, d.col)), id);
            }
        }
    }

    /// The symbol of the tuple field at `path`, as its own crate writes it, that the index has at the place `at` of `file`. A field is behind the name of its
    /// type, but one that a macro writes is at the start of the call or the attribute, and the name of the type comes after it.
    fn tuple_field(&self, file: u32, path: &str, at: (u32, u32)) -> Option<u32> {
        let (of, number) = path.rsplit_once("::")?;
        let number = number.parse().ok()?;
        let before = self.tuples.range((file, of, number, (0, 0))..=(file, of, number, at)).next_back();
        let after = self.tuples.range((file, of, number, at)..=(file, of, number, (u32::MAX, u32::MAX))).next();
        let is_made = self.out.files[file as usize].source.is_macro_at(at.0, at.1);
        let found = if is_made { after.or(before) } else { before.or(after) };
        found.map(|(_, &id)| id)
    }

    fn reference(&mut self, i: usize, r: &RefEntry, places: &Places<'a>, renames: &Renames) {
        let ws = self.ws;
        let reader = &ws.readers()[i];
        let (kind, span, path) = (DefKind::from(r.kind), r.span(), reader.get_str(r.target_path_offset()));
        let Some(file) = self.file(i, span.file_id()) else { return };
        let source = &self.out.files[file as usize].source;
        let Some(written) = source.range(span.start_line(), span.start_col(), span.end_line(), span.end_col()).map(|r| bare(&source.text[r])) else { return };
        let name = last_name(path);
        // Code a macro made has the macro's call or an argument for its place, and most of it names nothing written there.
        let renamed = || !r.is_macro_expansion() && renamed_from(renames, written, name);
        if written != name && !renamed() {
            return;
        }
        let place = (span.start_line(), span.start_col(), span.end_line(), span.end_col());
        let unit = Some(reader.target_unit(r)).filter(|u| !u.is_empty()).and_then(|u| ws.unit_match().readers_for_unit(u)).and_then(|r| r.first().copied());
        let target_file = reader.get_str(r.target_file_offset());
        let target = if target_file.is_empty() { None } else { self.locate(unit.unwrap_or(i), target_file, 0).or_else(|| self.locate(i, target_file, 0)) };
        let Some(target) = target else {
            if has_symbol(kind) {
                let id = self.external(unit, path, name, kind);
                self.out.files[file as usize].uses.insert((place.0, place.1, place.2, place.3, id));
            }
            return;
        };
        let at = (r.target_line(), r.target_col());
        if is_local(kind) {
            let source = &self.out.files[target as usize].source;
            if target == file && source.name_at(at.0, at.1).is_some_and(|n| bare(&source.text[n]) == name) {
                let f = &mut self.out.files[file as usize];
                f.locals.insert(((place.0, place.1), at));
                // The entry around a type or const parameter is that of the code that holds it, not its own.
                let ty = || reader.type_entry_at_file_id(span.file_id(), at.0, at.1);
                if let Some((ty, _)) = (kind == DefKind::Local && !f.local_types.contains_key(&at)).then(ty).flatten() {
                    f.local_types.entry(at).or_insert_with(|| ty.to_string());
                }
            }
            return;
        }
        // A crate inside the directory that is no member of the workspace, or is left out, has no definitions here.
        if has_symbol(kind) && self.out.files[target as usize].definitions.is_empty() {
            let id = self.external(unit, path, name, kind);
            self.out.files[file as usize].uses.insert((place.0, place.1, place.2, place.3, id));
            return;
        }
        let item = places.get(&(target, at.0, at.1)).and_then(|items| item_named(items, path, name));
        if let Some(id) = item.or_else(|| self.tuple_field(target, &unit.map_or(path.into(), |u| ws.readers()[u].recorded(path)), at)) {
            self.out.files[file as usize].uses.insert((place.0, place.1, place.2, place.3, id));
        }
    }

    /// The symbol of an item outside the exported directory, of the crate its path begins with.
    pub(super) fn external(&mut self, unit: Option<usize>, path: &str, name: &str, kind: DefKind) -> u32 {
        let ws = self.ws;
        let first = path.trim_start_matches(|c: char| c != '_' && !c.is_alphanumeric()).split(|c: char| c != '_' && !c.is_alphanumeric()).next().unwrap_or("");
        let krate = unit.map_or(first, |u| ws.readers()[u].crate_name());
        let none = Package { name: krate.to_string(), version: String::new() };
        let package = match unit {
            Some(u) => self.packages.entry(u).or_insert_with(|| package(ws, u)),
            None => &none,
        };
        // The containers as the crate itself has them, so its own export gives the same symbol.
        let kinds = unit.map(|u| {
            let r = &ws.readers()[u];
            let from_root = |d: &DefEntry| item_path::to_root(r.get_str(d.path_offset()), krate);
            let all = || r.definitions().iter().map(|d| (from_root(d), DefKind::from(d.kind))).filter(|(_, k)| has_symbol(*k)).collect();
            &*self.kinds.entry(u).or_insert_with(all)
        });
        let id = self.out.symbols.shared(symbol(package, krate, path, kind, |p| kinds.and_then(|k| k.get(p)).copied()));
        self.out.infos.entry(id).or_insert_with(|| Info { name: name.to_string(), kind, of_trait: false, takes_self: true, external: true, signature: None });
        id
    }
}

/// What the driver recorded next to a shard.
fn sidecar(ws: &WorkspaceIndex, reader: usize) -> Option<serde_json::Value> {
    ws.meta_path_at(reader).and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok())
}

/// The package of a shard, as its sidecar names it.
fn package(ws: &WorkspaceIndex, reader: usize) -> Package {
    let r = &ws.readers()[reader];
    let name = sidecar(ws, reader).and_then(|s| s["env"]["CARGO_PKG_NAME"].as_str().map(str::to_string));
    Package { name: name.unwrap_or_else(|| r.crate_name().to_string()), version: r.crate_version().to_string() }
}
