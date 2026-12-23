/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which workspace symbol a name completion offers with an import, and by which path. Only what the `use` it writes
//! surely compiles: an item `use` can name (no impl block, associated item, field or import of another module), by a
//! public path (`std::collections::HashSet`, not the definition path through the private `hash::set`; `ahash::AHashSet`,
//! with its crate), declared `pub` unless it is a std item, and no name the file already imports from elsewhere.

use super::auto_import::is_prelude_symbol;
use super::package_roots::{bin_root_of, crate_root, lib_root};
use super::std_import::StdImports;
use crate::live::ModuleLevel;
use crate::lsp::editing::public_path::{crate_path, public_path};
use crate::lsp::navigation::type_definition_parse::on_disk;
use ridx_format::{is_type_or_module, item_path, DefKind, Exports, WorkspaceIndex, WorkspaceSymbol};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Whether a `use` can bring in `s` by its name: an item of a module, not one inside a function.
pub(super) fn is_importable(ws: &WorkspaceIndex, s: &WorkspaceSymbol<'_>) -> bool {
    let is_item = matches!(
        s.kind,
        DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::Trait | DefKind::TyAlias | DefKind::Fn | DefKind::Const | DefKind::Static | DefKind::Macro | DefKind::Mod
    );
    let is_name = || !s.name.is_empty() && s.name.chars().all(|c| c.is_alphanumeric() || c == '_') && !s.name.starts_with(|c: char| c.is_ascii_digit());
    let owner = || ws.find_definition_by_path(&item_path::full(s.path.rsplit_once("::")?.0, s.crate_name));
    let in_function =
        || s.path.contains("{closure}") || s.path.contains("{block}") || owner().is_some_and(|owner| matches!(owner.kind, DefKind::Fn | DefKind::AssocFn | DefKind::Closure));
    is_item && is_name() && !in_function()
}

/// Where `import_path` finds what the prelude has in scope already: no `use` is to be written for it.
pub(super) const PRELUDE: &str = "std::prelude::v1::";

/// The path a `use` of `s` writes from a file of crate `current_crate`; `None` when no path is known to reach it.
/// `cache` keeps what was found for the completion's other candidates.
pub(super) fn import_path<'a>(s: &WorkspaceSymbol<'_>, current_crate: Option<&str>, current_file: &str, ws: &'a WorkspaceIndex, cache: &mut ImportCache<'a>) -> Option<String> {
    let std_crate = |name: &str| matches!(name, "std" | "core" | "alloc");
    let of_std = std_crate(s.crate_name) && std_crate(s.path.split("::").next().unwrap_or(""));
    let full = if of_std { s.path.to_string() } else { item_path::full(s.path, s.crate_name).into_owned() };
    let (krate, _) = full.split_once("::")?;
    if of_std && cache.is_in_prelude(s, &full) {
        return Some(format!("{PRELUDE}{}", s.name));
    }
    let in_crate = Some(krate) == current_crate;
    // A crate of the index that the file's crate does not depend on cannot be named there.
    if !in_crate && !std_crate(krate) && cache.linked.as_ref().is_some_and(|linked| !linked.contains(krate)) {
        return None;
    }
    let def = defining_file(s);
    // A binary (`src/main.rs`, a module of it, a `[[bin]]` path) shares the package's crate name, but its `crate::` is
    // the binary: an item of the package's library is reached through the library, as from another crate, and an
    // item of a binary is seen from nowhere else.
    let current_in_bin = in_crate && cache.in_bin_only(ws, current_file);
    // An item of any binary (this package's or another's) is reached from that binary only.
    let def_in_bin = cache.in_bin_only(ws, &def.to_string_lossy());
    let key = format!("{in_crate}:{current_in_bin}:{def_in_bin}:{:?}:{full}", s.kind);
    if let Some(found) = cache.roots.get(&key) {
        return found.clone();
    }
    let via_lib = || {
        let lib = lib_root(&def)?;
        match visibility(s) {
            Vis::ExportedMacro => Some(format!("{krate}::{}", s.name)),
            Vis::Pub => public_path(&lib, &full),
            _ => None,
        }
    };
    let found = match krate {
        "std" | "core" | "alloc" if !in_crate => cache.std.get_or_insert_with(|| StdImports::for_file(ws, current_file)).path_of(s, &full),
        _ if current_in_bin && !def_in_bin => via_lib(),
        _ if def_in_bin && !current_in_bin => None,
        _ => {
            let vis = visibility(s);
            // Within a binary its root is the file the binary starts at (`src/main.rs`, `src/bin/*`, a `[[bin]]`
            // path); it must be the binary that defines the item (a package's binaries do not see each other), and
            // from a module of a binary, whose root is not known, nothing is offered.
            let bin_root = current_in_bin.then(|| bin_root_of(Path::new(current_file))).flatten();
            let root = if current_in_bin { bin_root.clone() } else { cache.crate_root_of(ws, s, &def).or_else(|| crate_root(&def)) };
            let at_crate_root = full.matches("::").count() == 1;
            // An item of the crate root is reached by `krate::item` with no module on the way to read.
            let via_root = |find: fn(&Path, &str) -> Option<String>| match &root {
                Some(r) if current_in_bin && at_crate_root => (def == *r).then(|| full.clone()),
                Some(r) => find(r, &full),
                None if current_in_bin => None,
                None => at_crate_root.then(|| full.clone()),
            };
            let path = match vis {
                // `#[macro_export]` puts a `macro_rules!` at the crate root, whatever module defines it.
                Vis::ExportedMacro => Some(format!("{krate}::{}", s.name)),
                Vis::Pub if in_crate => via_root(crate_path),
                Vis::Pub => via_root(public_path),
                Vis::Crate if in_crate => via_root(crate_path),
                _ => None,
            };
            path.map(|p| if in_crate { p.replacen(&format!("{krate}::"), "crate::", 1) } else { p })
        }
    };
    // Reading the modules on the way to an item does not tell every path other crates have for it: `regex::Regex` comes
    // from a glob of a module elsewhere (`pub use crate::regex::string::*;`). The index has resolved those. A module like
    // `__private` is there for the macros of its crate.
    let from_outside = !std_crate(krate) && !def_in_bin && (!in_crate || current_in_bin);
    let found = if from_outside { found.filter(|path| !path.contains("::__")).or_else(|| cache.exported(ws, s)) } else { found };
    // Beside a module `config` of its own, a file names the crate `config` by `::config`.
    let is_hidden = |path: &String| path.split("::").next().is_some_and(|krate| cache.level.as_ref().is_some_and(|level| level.hides_crate(krate)));
    let found = found.map(|path| if is_hidden(&path) { format!("::{path}") } else { path });
    cache.roots.insert(key, found.clone());
    found
}

/// The file `s` is declared in, on disk (a crate's source root and its file path overlap: `ws/native` + `native/src/lib.rs`).
fn defining_file(s: &WorkspaceSymbol<'_>) -> PathBuf {
    on_disk(s.resolved_path())
}

#[derive(Debug, PartialEq, Eq)]
enum Vis {
    Pub,
    /// `pub(crate)`, `pub(super)`, `pub(in …)`.
    Crate,
    ExportedMacro,
    Private,
}

/// How `s` is declared: the text before its name, attributes on its line or the lines above (`#[inline] pub fn`,
/// `#[macro_export]`) and a `pub` alone on the line before (`pub\nfn`) taken into account.
fn visibility(s: &WorkspaceSymbol<'_>) -> Vis {
    let Ok(text) = std::fs::read_to_string(defining_file(s)) else { return Vis::Private };
    let lines: Vec<&str> = text.lines().collect();
    let at = s.span.start_line().saturating_sub(1) as usize;
    let Some(line) = lines.get(at) else { return Vis::Private };
    let mut head = line.split(s.name).next().unwrap_or("").trim_start();
    while let Some(rest) = head.strip_prefix("#[") {
        head = rest.split_once(']').map_or("", |(_, after)| after).trim_start();
    }
    let attrs_above = lines[..at].iter().rev().map(|l| l.trim()).take_while(|l| l.starts_with("#[") || l.starts_with("///") || *l == "pub").collect::<Vec<_>>();
    if head.starts_with("macro_rules!") {
        // `#[macro_export]` on the line above, or on the macro's own line before `macro_rules!`.
        let before_macro = line.split("macro_rules!").next().unwrap_or("");
        let exported = before_macro.contains("#[macro_export") || attrs_above.iter().any(|l| l.starts_with("#[macro_export"));
        return if exported { Vis::ExportedMacro } else { Vis::Private };
    }
    if head.starts_with("pub(") {
        Vis::Crate
    } else if head.starts_with("pub ") || attrs_above.first() == Some(&"pub") {
        Vis::Pub
    } else {
        Vis::Private
    }
}

/// Whether the file's own `use` items already bring a name `name` into scope, by whatever path: importing another
/// `name` would clash with it (E0252). A `use` inside `mod tests { … }` or a function brings nothing in elsewhere.
pub(crate) fn name_imported(doc: &str, name: &str) -> bool {
    super::use_tree::level_imports(doc, (0, doc.len()), name)
}

/// The names the module level at a cursor already sees imported (its own `use`s, and the file's through a `use super::*;`
/// of an inline module), read once for a completion: read again for each of
/// its thousands of candidates, they took about two thirds of a completion of `p` in a 3,000-line file (1.7 s).
pub(super) struct ImportedAt {
    names: std::collections::HashSet<String>,
    /// The file imports everything of the module above it (`use super::*;` at its top), and the level typed at sees it.
    globs_parent: bool,
    /// That module (crate-relative, `""` for the crate root), once `with_parent_of` read it from the index.
    parent: Option<String>,
}

impl ImportedAt {
    pub(super) fn new(doc: &str, cursor: usize) -> Self {
        let level = super::use_tree::level_at(doc, cursor);
        let file = (0, doc.len());
        let mut names = super::use_tree::level_names(doc, level);
        let inner_globs = level.0 > 0 && super::use_tree::level_globs_super(doc, level);
        if inner_globs {
            names.extend(super::use_tree::level_names(doc, file));
        }
        // An inline module sees what the file imports only through its own `use super::*;`.
        let globs_parent = (level.0 == 0 || inner_globs) && super::use_tree::level_globs_super(doc, file);
        Self { names, globs_parent, parent: None }
    }

    /// Reads from the index the module above `file`, when the file imports everything of it.
    pub(super) fn with_parent_of(mut self, ws: &WorkspaceIndex, file: &str) -> Self {
        if self.globs_parent {
            self.parent = ws.module_of_file(file).filter(|m| !m.is_empty()).map(|m| m.rsplit_once("::").map_or(String::new(), |(p, _)| p.to_string()));
        }
        self
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    /// Whether `s` is in scope as it is: the level imports its name, or the `use super::*;` of the file brings in the
    /// module that defines it. `OrderKind` of `api::orders`, typed in `api/orders/stream.rs`, was not offered at all: no
    /// `use` of it was found, from a crate root that takes `api` from elsewhere by `#[path]`.
    pub(super) fn sees(&self, s: &WorkspaceSymbol<'_>, current_crate: Option<&str>) -> bool {
        self.contains(s.name) || self.parent.as_deref().is_some_and(|m| current_crate == Some(s.crate_name) && module_of(s) == m)
    }
}

/// The crate-relative module `s` is declared in (`""` at the crate root).
fn module_of<'a>(s: &WorkspaceSymbol<'a>) -> &'a str {
    item_path::to_root(s.path, s.crate_name).rsplit_once("::").map_or("", |(m, _)| m)
}

/// What `import_path` learned during one completion: the public path found per item, and whether a file lies in a
/// binary only (asked once per file, not once per candidate).
#[derive(Default)]
pub(super) struct ImportCache<'a> {
    /// The crates that a path in the file typed in can start with; `None` when the index does not tell them.
    linked: Option<HashSet<&'a str>>,
    /// The names of the module typed in, where the `use` goes; `None` for a file that no unit of the index has.
    level: Option<ModuleLevel>,
    std: Option<StdImports<'a>>,
    roots: HashMap<String, Option<String>>,
    bin_only: HashMap<String, bool>,
    crate_roots: HashMap<String, Option<PathBuf>>,
    /// What each library exports, by the number of its reader.
    exports: HashMap<usize, Option<Exports>>,
}

impl<'a> ImportCache<'a> {
    pub(super) fn for_file(ws: &'a WorkspaceIndex, file: &str, level: Option<ModuleLevel>) -> Self {
        Self { linked: ws.crates_linked_from(file), level, ..Self::default() }
    }

    /// Whether the module typed in takes no `use` of `s`: it has the name for an item of its own, or uses it for a crate.
    /// After `use config::config;` the crate `config` cannot be named there any more; a macro or function hides no crate.
    pub(super) fn is_name_taken(&self, s: &WorkspaceSymbol<'_>) -> bool {
        let hides_a_crate = is_type_or_module(s.kind) && self.linked.as_ref().is_some_and(|linked| linked.contains(s.name));
        hides_a_crate || self.level.as_ref().is_some_and(|level| level.has(s.name, s.kind))
    }

    /// Whether the prelude brings `s`, the item at `full`, into the module typed in.
    fn is_in_prelude(&self, s: &WorkspaceSymbol<'_>, full: &str) -> bool {
        // An export of the standard library has the path of the original for a signature.
        self.level.as_ref().map_or_else(|| is_prelude_symbol(full), |level| level.has_in_prelude(full) || s.signature.is_some_and(|original| level.has_in_prelude(original)))
    }

    fn in_bin_only(&mut self, ws: &WorkspaceIndex, file: &str) -> bool {
        *self.bin_only.entry(file.to_string()).or_insert_with(|| ws.file_in_bin_only(file))
    }

    /// The shortest path by which other crates name `s`, `None` when it is not `pub` or no module exports it.
    fn exported(&mut self, ws: &WorkspaceIndex, s: &WorkspaceSymbol<'_>) -> Option<String> {
        // An item of a library can be told of the unit of its tests, which no crate names.
        let is_library = |idx: &usize| ws.target_kind_at(*idx).is_none_or(|kind| kind.is_lib());
        let idx = reader_of(ws, s).filter(is_library).or_else(|| readers_of_crate(ws, s.crate_name).find(is_library))?;
        self.exports.entry(idx).or_insert_with(|| ws.exports(idx)).as_ref()?.path_of(&ws.readers()[idx], s.path, s.kind)
    }

    /// The root file of the crate of `s` as its index records it (the unit's first file), for an item in `def`: a crate
    /// can take its modules from another package's sources (`crates/core/src/lib.rs` with
    /// `#[path = "../../../src/api/mod.rs"] pub mod api;`), and the package above `def` is not its root then.
    fn crate_root_of(&mut self, ws: &WorkspaceIndex, s: &WorkspaceSymbol<'_>, def: &Path) -> Option<PathBuf> {
        let key = format!("{}\0{}", s.crate_name, s.unit_key.unwrap_or_default());
        self.crate_roots
            .entry(key)
            .or_insert_with(|| {
                let root = Path::new(ws.readers()[reader_of(ws, s)?].get_file(0));
                if root.as_os_str().is_empty() || root.extension().is_none_or(|e| e != "rs") {
                    return None;
                }
                if root.is_absolute() {
                    return Some(root.to_path_buf()).filter(|p| p.is_file());
                }
                s.source_root.map(|r| r.join(root)).into_iter().chain(def.ancestors().map(|a| a.join(root))).find(|p| p.is_file())
            })
            .clone()
    }
}

fn readers_of_crate<'a>(ws: &'a WorkspaceIndex, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    (0..).zip(ws.readers()).filter(move |(_, r)| r.crate_name() == name).map(|(idx, _)| idx)
}

/// The reader that holds `s`: that of its unit, else the first of its crate.
fn reader_of(ws: &WorkspaceIndex, s: &WorkspaceSymbol<'_>) -> Option<usize> {
    let of_unit = s.unit_key.and_then(|unit| readers_of_crate(ws, s.crate_name).find(|&idx| ws.readers()[idx].unit_key() == unit));
    of_unit.or_else(|| readers_of_crate(ws, s.crate_name).next())
}

/// The byte ranges of the inline modules of `text` (`mod tests { … }`, nested ones too), braces included: what is
/// declared in one is seen inside it only (a `use` of `mod tests` brings nothing into the functions above it).
pub(crate) fn inline_mod_ranges(text: &str) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    for (p, _) in text.match_indices("mod ") {
        if p > 0 && (b[p - 1].is_ascii_alphanumeric() || b[p - 1] == b'_') {
            continue;
        }
        let line_start = text[..p].rfind('\n').map_or(0, |i| i + 1);
        if text[line_start..p].contains("//") {
            continue;
        }
        let rest = &text[p + 4..];
        let name_len = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
        let after = &rest[name_len..];
        if name_len == 0 || !after.trim_start().starts_with('{') {
            continue;
        }
        let open = p + 4 + name_len + after.find('{').unwrap_or(0);
        let mut depth = 0usize;
        for (i, c) in text[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        out.push((open, open + i));
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_inline_module_ranges() {
        let text = "use a::B;\nfn f() {}\n#[cfg(test)]\nmod tests {\n    use crate::x::Flat;\n    mod inner { fn g() {} }\n}\n// mod commented {\nmod file_mod;\n";
        let ranges = inline_mod_ranges(text);
        assert_eq!(ranges.len(), 2, "{ranges:?}");
        let flat = text.find("Flat").unwrap();
        assert!(ranges.iter().any(|&(s, e)| s < flat && flat < e));
        assert!(!ranges.iter().any(|&(s, e)| s < text.find("fn f").unwrap() && text.find("fn f").unwrap() < e));
    }

    #[test]
    fn test_a_name_imported_by_any_path_is_in_scope() {
        let doc = "use hashbrown::HashMap;\nuse std::{fmt, collections::{BTreeMap as Tree, VecDeque}};\nfn f() {}\nmod tests {\n    use std::collections::HashSet;\n}\n";
        assert!(name_imported(doc, "HashMap"));
        assert!(name_imported(doc, "VecDeque"));
        assert!(name_imported(doc, "Tree"), "an alias");
        assert!(!name_imported(doc, "HashSet"), "imported inside `mod tests` only");
        assert!(!name_imported(doc, "collections"), "a path segment is no import of that name");
        assert!(!name_imported(doc, "f"), "a function of the file is no import");
        assert!(!name_imported("use a::Foo as Bar;\n", "Foo"), "an alias brings in the alias only");
        assert!(name_imported("#[cfg(test)]\nuse a::Foo;\n", "Foo"));
        let tests = "use std::collections::HashSet;\nmod tests {\n    use super::*;\n    use crate::x::Flat;\n    fn t() {}\n}\n";
        let at = tests.find("fn t").unwrap();
        assert!(ImportedAt::new(tests, at).contains("Flat"));
        assert!(ImportedAt::new(tests, at).contains("HashSet"), "the file's import, through `use super::*`");
        assert!(!ImportedAt::new(tests, 0).contains("Flat"));
    }

    /// `OrderKind` of `api::orders`, typed in `api/orders/stream.rs` under `use super::*;`, was not offered at all.
    #[test]
    fn test_use_super_glob_brings_in_the_module_above() {
        let sym = |crate_name: &'static str, path: &'static str| WorkspaceSymbol {
            crate_name,
            name: path.rsplit("::").next().unwrap(),
            path,
            kind: DefKind::Enum,
            file: "/w/src/api/orders/mod.rs",
            span: ridx_format::Span::new(0, 1, 1, 1, 1),
            signature: None,
            is_macro_expansion: false,
            source_root: None,
            unit_key: None,
        };
        let doc = "use super::http;\nuse super::*;\nfn f() {}\nmod tests {\n    fn t() {}\n}\nmod more {\n    use super::*;\n    fn u() {}\n}\n";
        let at = |text: &str| {
            let mut i = ImportedAt::new(doc, doc.find(text).unwrap());
            if i.globs_parent {
                i.parent = Some("api::orders".to_string());
            }
            i
        };
        let top = at("fn f");
        assert!(top.sees(&sym("core", "api::orders::OrderKind"), Some("core")));
        assert!(top.sees(&sym("core", "core::api::orders::OrderKind"), Some("core")), "a path with the crate's name");
        assert!(!top.sees(&sym("core", "api::orders::inner::Deep"), Some("core")), "a module below it");
        assert!(!top.sees(&sym("core", "api::Other"), Some("core")), "a module above it");
        assert!(!top.sees(&sym("other", "api::orders::OrderKind"), Some("core")), "another crate");
        assert!(!at("fn t").sees(&sym("core", "api::orders::OrderKind"), Some("core")), "an inline module without its own glob");
        assert!(at("fn u").sees(&sym("core", "api::orders::OrderKind"), Some("core")), "one with `use super::*;`");
        assert!(!ImportedAt::new("use super::http;\nfn f() {}\n", 20).globs_parent, "no glob");
    }
}
