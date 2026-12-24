/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The root of a crate: which crate a path starts with, and what the path can go on with there. A crate and a module of
//! one name (`config::config`) are two things here.

use super::manifest::{WorkspaceReference, WorkspaceSymbol};
use super::WorkspaceIndex;
use crate::format::{DefEntry, DefKind, ItemVis, TyDefId, UseOwner};
use crate::item_path;
use crate::reader::{IndexReader, ResolvedDefinition};
use crate::ty_arena::UseView;
use std::borrow::Cow;
use std::collections::HashSet;
use std::path::PathBuf;

/// Whether an item of this kind has a name in the namespace of modules and types, where the names of crates are too.
pub fn is_type_or_module(kind: DefKind) -> bool {
    matches!(
        kind,
        DefKind::Mod | DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::Trait | DefKind::TraitAlias | DefKind::TyAlias | DefKind::ForeignTy | DefKind::ExternCrate
    )
}

/// Whether a definition of this kind is an item that a path can name in its module, not an import or a part of an item.
fn is_item_of_module(kind: DefKind) -> bool {
    is_type_or_module(kind) || matches!(kind, DefKind::Fn | DefKind::Const | DefKind::Static | DefKind::Macro)
}

/// The number of the macro that `reader` has at `path`, declared from the 1-based `line` on.
fn macro_at<B: AsRef<[u8]>>(reader: &IndexReader<B>, path: &str, line: u32) -> Option<u32> {
    let is_it = |found: &DefEntry| DefKind::from(found.kind) == DefKind::Macro && !found.is_reexport() && found.span().start_line() == line;
    reader.definitions_at_path(path).find(|(_, found)| is_it(found)).map(|(number, _)| number)
}

/// Where the name of an item is unique in its module. A type, a function and a macro can have one name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Namespace {
    Types,
    Values,
    Macros,
}

impl Namespace {
    pub(super) fn of(kind: DefKind) -> Self {
        match kind {
            DefKind::Macro => Self::Macros,
            kind if is_type_or_module(kind) || kind == DefKind::Variant => Self::Types,
            _ => Self::Values,
        }
    }
}

impl WorkspaceIndex {
    /// Whether `def` is a crate itself, not a module of it that has the crate's name.
    pub fn is_crate_root(&self, def: &ResolvedDefinition<'_>) -> bool {
        def.kind == DefKind::Mod && def.reader_idx.and_then(|i| self.readers.get(i)).is_some_and(|r| def.path.is_empty() || def.path == r.crate_name())
    }

    /// The reader of the crate that `start`, written before the first `::` of a path in `file`, stands for: `crate` is
    /// the crate of the file, another name the crate it links under this name (`::name` always). `None` for a module or
    /// import of the file, and for the standard library.
    pub fn crate_at_path_start(&self, file: &str, start: &str) -> Option<usize> {
        let own = self.reader_index_for_file(file).or_else(|| self.candidate_reader_indices_for_file(file).into_iter().next())?;
        if start == "crate" {
            return Some(own);
        }
        let name = start.trim_start_matches("::");
        if name.is_empty() || name.contains("::") || matches!(name, "self" | "super" | "Self" | "core" | "alloc" | "std") {
            return None;
        }
        if name == start && self.resolve_qualifier(file, name).is_some_and(|d| !self.is_crate_root(&d)) {
            return None;
        }
        self.linked_crate(own, name)
    }

    /// The reader of the crate that the crate of reader `own` links under `name`.
    pub(super) fn linked_crate(&self, own: usize, name: &str) -> Option<usize> {
        let linked = self.reader_extern_units.get(own).and_then(|units| units.get(name)).and_then(|unit| self.readers_for_unit_fast(unit).first().copied());
        linked.or_else(|| {
            let named = if self.sees_crate(own, name) { self.readers_for_crate_fast(name) } else { return None };
            let is_lib = |i: &usize| self.target_kinds.get(*i).copied().flatten().is_none_or(|k| k.is_lib());
            named.iter().copied().find(is_lib)
        })
    }

    /// Whether `name` is that of a crate, one of the index or of the standard library.
    pub(super) fn names_a_crate(&self, name: &str) -> bool {
        matches!(name, "core" | "alloc" | "std" | "proc_macro") || self.has_crate(name)
    }

    /// The readers of the crates that `file` is part of; for a file that no crate has yet, that of its package's library.
    fn crates_of_file(&self, file: &str) -> Vec<usize> {
        let of_package = self.reader_indices_for_file(file);
        let having: Vec<usize> = of_package.iter().copied().filter(|&idx| self.target_file_id_for_reader(idx, file).is_some()).collect();
        if having.is_empty() {
            self.reader_index_from_indices(&of_package, file).into_iter().collect()
        } else {
            having
        }
    }

    /// Whether each crate that `file` is part of has `extern crate {name};` at its root. No other crate can name alloc.
    pub fn declares_extern_crate(&self, file: &str, name: &str) -> bool {
        let declares = |idx: &usize| self.readers[*idx].use_by_name(UseOwner::CrateRoot, name).is_some_and(|import| import.is_extern_crate());
        let crates = self.crates_of_file(file);
        !crates.is_empty() && crates.iter().all(declares)
    }

    /// The crate of reader `idx` itself, named and written like a path that starts with it.
    pub(super) fn crate_root(&self, idx: usize) -> Option<ResolvedDefinition<'_>> {
        let reader = self.readers.get(idx)?;
        let is_root = |path| reader.find_definition_by_path(path).filter(|d| DefKind::from(d.kind) == DefKind::Mod);
        // The crates of the standard library write their own name in every path of theirs, the root's too.
        let def = is_root("").or_else(|| is_root(reader.crate_name()))?;
        let mut root = self.make_resolved_definition(idx, def);
        (root.name, root.path) = (reader.crate_name(), reader.crate_name());
        Some(root)
    }

    /// The root files of the crates that `file` is part of: for a module of a binary beside a library, the binary's.
    pub fn crate_root_files(&self, file: &str) -> Vec<PathBuf> {
        let root = |idx: usize| self.crate_root(idx).map(|root| root.resolved_path());
        self.crates_of_file(file).into_iter().filter_map(root).collect()
    }

    /// The uses of the crate with this root: its name in other crates, and in its own files the token `crate` (a `self` at
    /// the root too), whose target has an empty path.
    pub(super) fn uses_of_crate<'a>(&'a self, root: &ResolvedDefinition<'a>) -> Vec<WorkspaceReference<'a>> {
        let explicit = Some((root.file, root.start_line, root.kind, root.name));
        let find = |path: &str| self.find_references_for_unit_with_target(path, root.unit_key, explicit);
        // The name of a binary's crate is that of the library beside it, when anything uses it.
        let krate = root.reader_idx.filter(|_| self.is_root_of_library(root)).map(|i| self.readers[i].crate_name());
        let mut uses = krate.map(find).unwrap_or_default();
        let place = |r: &WorkspaceReference<'a>| (r.source_root, r.file, r.span.start_line(), r.span.start_col());
        let named: HashSet<_> = uses.iter().map(place).collect();
        uses.extend(find("").into_iter().filter(|r| !named.contains(&place(r))));
        uses
    }

    /// Whether this is the root of a library, or of its unit tests, which are compiled from the same files.
    fn is_root_of_library(&self, root: &ResolvedDefinition<'_>) -> bool {
        let is_lib = |i: usize| self.target_kinds.get(i).copied().flatten().is_none_or(|k| k.is_lib());
        let same_file = |lib: usize| self.crate_root(lib).is_some_and(|lib| lib.resolved_path() == root.resolved_path());
        root.reader_idx.is_some_and(|i| is_lib(i) || self.readers_for_crate_fast(self.readers[i].crate_name()).iter().any(|&lib| is_lib(lib) && same_file(lib)))
    }

    /// `path`, written by the shard of reader `idx`, as the shards of other crates write it. One of no shard is complete.
    pub fn complete_path<'p>(&self, idx: Option<usize>, path: &'p str) -> Cow<'p, str> {
        idx.and_then(|idx| self.readers.get(idx)).map_or(Cow::Borrowed(path), |reader| reader.complete(path))
    }

    /// The path of `def` as the shards of other crates write it.
    pub fn full_path<'p>(&self, def: &ResolvedDefinition<'p>) -> Cow<'p, str> {
        self.complete_path(def.reader_idx, def.path)
    }

    /// `ty`, a type or trait written by the shard of reader `idx`, as the shards of other crates write it.
    pub fn complete_type<'t>(&self, idx: Option<usize>, ty: &'t str) -> Cow<'t, str> {
        idx.and_then(|idx| self.readers.get(idx)).map_or(Cow::Borrowed(ty), |reader| reader.complete_type(ty))
    }

    /// The item that `import`, a `use`, brings in. The import has its path for a signature, written like every path of
    /// the shard; one that rustc has no item for (`use std::u32;`) has the text of the `use`.
    pub(super) fn imported(&self, import: &ResolvedDefinition<'_>, depth: u8) -> Option<ResolvedDefinition<'_>> {
        let target = import.signature.map(|sig| sig.trim_end_matches("::*")).filter(|target| !target.is_empty())?;
        let find = |path: &str| self.find_definition_by_path_depth(path, depth).filter(|d| !matches!(d.kind, DefKind::Use | DefKind::Local));
        find(&self.complete_path(import.reader_idx, target)).or_else(|| {
            let (module, _) = import.path.rsplit_once("::")?;
            find(&format!("{module}::{}", target.strip_prefix("self::").unwrap_or(target)))
        })
    }

    /// Definition `number` of reader `idx`; the root of its crate under the crate's name.
    pub fn definition_by_number(&self, idx: usize, number: u32) -> Option<ResolvedDefinition<'_>> {
        let def = self.make_resolved_definition(idx, self.readers.get(idx)?.definitions().get(number as usize)?);
        if self.is_crate_root(&def) {
            self.crate_root(idx)
        } else {
            Some(def)
        }
    }

    /// `def`, or the trait at its path when it is the derive macro of it (`core::cmp::PartialOrd` is both).
    pub fn trait_over_derive<'a>(&'a self, def: ResolvedDefinition<'a>) -> ResolvedDefinition<'a> {
        let of_derive = || {
            let idx = def.reader_idx.filter(|_| def.kind == DefKind::Macro)?;
            let (_, found) = self.readers.get(idx)?.definitions_at_path(def.path).find(|(_, d)| DefKind::from(d.kind) == DefKind::Trait)?;
            Some(self.make_resolved_definition(idx, found))
        };
        of_derive().unwrap_or(def)
    }

    /// The item that `path` leads to from the root of the crate of reader `idx`, through the `use`s of its modules too:
    /// `Kind` for `mod settings; pub use settings::{Kind, Show};`.
    pub(super) fn item_through_uses(&self, idx: usize, path: &str) -> Option<ResolvedDefinition<'_>> {
        let (mut idx, mut module) = (idx, None::<u32>);
        let mut segments = path.split("::");
        while let Some(name) = segments.next() {
            let reader = &self.readers[idx];
            let defs = reader.definitions();
            let declared = match module.and_then(|m| defs.get(m as usize)) {
                Some(m) => Cow::Owned(format!("{}::{name}", reader.get_str(m.path_offset()))),
                None => reader.from_root(name),
            };
            let declared = reader.find_definition_by_path(&declared).filter(|d| DefKind::from(d.kind) != DefKind::Use);
            let def = match declared {
                Some(def) => self.make_resolved_definition(idx, def),
                None => {
                    let import = reader.use_by_name(module.map_or(UseOwner::CrateRoot, UseOwner::Def), name)?;
                    self.targets_of(idx, &import).next()?
                }
            };
            let rest = segments.clone().collect::<Vec<_>>().join("::");
            if rest.is_empty() {
                return Some(def);
            }
            idx = def.reader_idx?;
            if def.kind != DefKind::Mod {
                return self.find_definition_by_path(&format!("{}::{rest}", item_path::full(def.path, self.readers[idx].crate_name())));
            }
            module = if self.is_crate_root(&def) { None } else { Some(self.readers[idx].definition_index_by_path(def.path)?) };
        }
        None
    }

    /// The items at the root of the crate of reader `idx` with their names there: those it declares, then those its
    /// `use`s bring in. `inside` is for a path in the crate itself; from another crate only what is `pub` can be named.
    pub fn items_at_root(&self, idx: usize, inside: bool) -> Vec<(&str, ResolvedDefinition<'_>)> {
        let reader = &self.readers[idx];
        let krate = reader.crate_name();
        let seen_from_there = |vis: ItemVis| inside || vis == ItemVis::Public;
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        // An item called `r#type` is `type` among the `use`s.
        let bare = |name: &'_ str| -> String { name.strip_prefix("r#").unwrap_or(name).to_string() };
        let mut add = |name, def: &ResolvedDefinition<'_>| seen.insert((bare(name), def.kind as u8, def.file.to_string(), def.start_line, def.start_col));
        for (number, def) in reader.definitions().iter().enumerate() {
            let kind = DefKind::from(def.kind);
            if !is_item_of_module(kind) || !seen_from_there(def.item_vis()) || (kind == DefKind::Macro && reader.is_macro_by_place(number as u32)) {
                continue;
            }
            let name = reader.get_str(def.name_offset());
            // `#[macro_export]` puts a macro at the root, whatever module it is written in.
            let exported = kind == DefKind::Macro && def.item_vis() == ItemVis::Public;
            if !name.is_empty() && (exported || item_path::to_root(reader.get_str(def.path_offset()), krate) == name) {
                let def = self.make_resolved_definition(idx, def);
                if add(name, &def) {
                    items.push((name, def));
                }
            }
        }
        items.extend(self.items_named_by_uses(idx, UseOwner::CrateRoot, seen_from_there).into_iter().filter(|(name, def)| add(name, def)));
        if inside {
            let named: HashSet<(String, Namespace)> = items.iter().map(|(name, def)| (bare(name), Namespace::of(def.kind))).collect();
            // The names of the other globs are among those of the `use`s.
            for glob in reader.glob_uses_for_owner(UseOwner::CrateRoot).filter(|u| u.vis == ItemVis::Private && !u.is_prelude()) {
                let brought_in = self.items_of_glob(idx, &glob).into_iter().filter(|(name, def)| !named.contains(&(bare(name), Namespace::of(def.kind))) && add(name, def));
                items.extend(brought_in);
            }
        }
        items
    }

    /// Whether its own name in the module that declares it leads nowhere for the macro `def`. A `macro_rules!` is seen by what stands
    /// below it, and with `#[macro_export]` it has a path at the root of its crate. A `use` that names it is an item of its own.
    pub fn is_macro_without_path(&self, def: &ResolvedDefinition<'_>) -> bool {
        let Some(reader) = def.reader_idx.filter(|_| def.kind == DefKind::Macro && !def.is_reexport).and_then(|idx| self.readers.get(idx)) else { return false };
        let is_at_root = !item_path::to_root(def.path, reader.crate_name()).contains("::");
        let made = macro_at(reader, def.path, def.start_line).and_then(|number| reader.macro_def_for_def(number));
        made.is_some_and(|made| made.is_macro_rules() && !(made.is_exported() && is_at_root))
    }

    /// Whether the module that declares the macro `s` has a `use` of its name for more of the crate, as `pub(crate) use name;`.
    pub fn is_macro_shown_by_a_use(&self, s: &WorkspaceSymbol<'_>) -> bool {
        let name = s.name.strip_prefix("r#").unwrap_or(s.name);
        let shown_by = |&idx: &usize| {
            let reader = &self.readers[idx];
            let number = macro_at(reader, s.path, s.span.start_line())?;
            let owner = match item_path::to_root(s.path, reader.crate_name()).rsplit_once("::") {
                None => UseOwner::CrateRoot,
                Some((module, _)) => UseOwner::Def(reader.definition_index_by_path(&reader.from_root(module))?),
            };
            let brings_in = |import: &UseView<'_>| import.macro_def.and_then(|target| reader.ty_arena().def(target)?.local_def_idx);
            reader.uses_for_owner(owner).find(|import| import.name == name && import.vis != ItemVis::Private && brings_in(import) == Some(number))
        };
        self.readers_for_crate_fast(s.crate_name).iter().find_map(shown_by).is_some()
    }

    /// The items that the `use`s of `owner` in the crate of reader `idx` name, under the names they have there.
    fn items_named_by_uses(&self, idx: usize, owner: UseOwner, is_seen: impl Fn(ItemVis) -> bool) -> Vec<(&str, ResolvedDefinition<'_>)> {
        let uses = self.readers[idx].uses_for_owner(owner).filter(|u| !u.is_glob() && !u.is_underscore() && is_seen(u.vis));
        uses.flat_map(|u| self.targets_of(idx, &u).map(move |def| (u.name, def))).collect()
    }

    /// The items that `import`, a `use` of the crate of reader `idx`, names: a type or module, a value, a macro.
    fn targets_of<'a>(&'a self, idx: usize, import: &UseView<'a>) -> impl Iterator<Item = ResolvedDefinition<'a>> {
        let targets = [(import.type_def, Namespace::Types), (import.value_def, Namespace::Values), (import.macro_def, Namespace::Macros)];
        targets.into_iter().filter_map(move |(target, namespace)| self.use_target(idx, target?, namespace))
    }

    /// The items that the `use`s of the module at `path`, which starts with its crate, bring in under the names they have there: for
    /// code in `file`, which sees only the `pub` ones of another crate.
    pub fn items_used_in<'a>(&'a self, file: &str, path: &str) -> Vec<(&'a str, ResolvedDefinition<'a>)> {
        let (krate, here) = (path.split("::").next().unwrap_or(path), self.crate_name_for_file(file));
        let is_seen = |vis: ItemVis| vis == ItemVis::Public || here == Some(krate);
        let is_module = |(_, def): &(u32, &DefEntry)| DefKind::from(def.kind) == DefKind::Mod && !def.is_reexport();
        let mut items = Vec::new();
        for idx in self.candidate_reader_indices_for_file(file).into_iter().filter(|&idx| self.readers[idx].crate_name() == krate) {
            let module = self.readers[idx].definitions_at_path(&self.readers[idx].recorded(path)).find(is_module).map(|(number, _)| UseOwner::Def(number));
            items.extend(module.into_iter().flat_map(|module| self.items_named_by_uses(idx, module, is_seen)));
        }
        items
    }

    /// What the glob `import` at the root of the crate of reader `idx` brings in: the items of a module or a crate that
    /// can be seen from there, or the variants of an enum.
    fn items_of_glob(&self, idx: usize, import: &UseView<'_>) -> Vec<(&str, ResolvedDefinition<'_>)> {
        let Some(from) = import.type_def.and_then(|target| self.use_target(idx, target, Namespace::Types)) else { return Vec::new() };
        let Some(other) = from.reader_idx else { return Vec::new() };
        if self.is_crate_root(&from) {
            // `use crate::*;` there brings in nothing new.
            return if other == idx { Vec::new() } else { self.items_at_root(other, false) };
        }
        let reader = &self.readers[other];
        let of_enum = from.kind == DefKind::Enum;
        let is_seen = |vis: ItemVis| vis == ItemVis::Public || (other == idx && vis == ItemVis::Crate);
        let is_brought_in = |def: &&DefEntry| match DefKind::from(def.kind) {
            kind if of_enum => kind == DefKind::Variant,
            // A macro is seen by its text, or stands at the root of its crate.
            kind => kind != DefKind::Macro && is_item_of_module(kind) && is_seen(def.item_vis()),
        };
        let declared = reader.find_definitions_by_owner(from.path).into_iter().filter(is_brought_in);
        let mut items: Vec<_> = declared.map(|def| (reader.get_str(def.name_offset()), self.make_resolved_definition(other, def))).collect();
        let module = reader.definitions_at_path(from.path).find(|(_, def)| DefKind::from(def.kind) == from.kind);
        items.extend(module.into_iter().flat_map(|(number, _)| self.items_named_by_uses(other, UseOwner::Def(number), is_seen)));
        items
    }

    /// The definition that `target`, named by a `use` of the crate of reader `idx`, stands for: that of `namespace` where a path leads to
    /// more than one.
    pub(super) fn use_target(&self, idx: usize, target: TyDefId, namespace: Namespace) -> Option<ResolvedDefinition<'_>> {
        let reader = &self.readers[idx];
        let target = reader.ty_arena().def(target)?;
        if let Some(local) = target.local_def_idx {
            return reader.definitions().get(local as usize).map(|def| self.make_resolved_definition(idx, def));
        }
        let unit = target.extern_unit?;
        let at = |other: usize, path: &str| {
            let of_namespace = self.readers[other].definitions_at_path(path).map(|(_, def)| def).find(|def| Namespace::of(DefKind::from(def.kind)) == namespace);
            of_namespace.or_else(|| self.readers[other].find_definition_by_path(path)).map(|def| self.make_resolved_definition(other, def))
        };
        if matches!(unit, "core" | "alloc" | "std") {
            // These go by their names, which they write in every path of theirs. The compiler names their roots in every crate.
            return self.readers_for_crate_fast(unit).iter().filter(|_| target.path != unit).find_map(|&other| at(other, target.path));
        }
        self.readers_for_unit_fast(unit).iter().find_map(|&other| {
            let dest = &self.readers[other];
            if target.path == dest.crate_name() {
                return self.crate_root(other);
            }
            at(other, &dest.recorded(target.path))
        })
    }
}
