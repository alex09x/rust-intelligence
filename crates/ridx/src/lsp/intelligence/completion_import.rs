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

use crate::lsp::editing::public_path::{crate_path, public_path};
use crate::lsp::navigation::type_definition_parse::{on_disk, sysroot_rust_src};
use ridx_format::{DefKind, WorkspaceSymbol};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Kinds of items a `use` can bring in by name.
pub(super) fn importable(s: &WorkspaceSymbol<'_>) -> bool {
    matches!(
        s.kind,
        DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::Trait | DefKind::TyAlias | DefKind::Fn | DefKind::Const | DefKind::Static | DefKind::Macro | DefKind::Mod
    ) && !s.name.is_empty()
        && s.name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !s.name.starts_with(|c: char| c.is_ascii_digit())
}

/// The path a `use` of `s` writes from a file of crate `current_crate`; `None` when no path is known to reach it.
/// `cache` keeps what was found for the completion's other candidates.
pub(super) fn import_path(s: &WorkspaceSymbol<'_>, current_crate: Option<&str>, current_file: &str, ws: &ridx_format::WorkspaceIndex, cache: &mut ImportCache) -> Option<String> {
    let first = s.path.split("::").next().unwrap_or("");
    let full = if first == s.crate_name || matches!(first, "std" | "core" | "alloc") { s.path.to_string() } else { format!("{}::{}", s.crate_name, s.path) };
    let (krate, _) = full.split_once("::")?;
    let in_crate = Some(krate) == current_crate;
    let def = defining_file(s);
    // A binary (`src/main.rs`, a module of it, a `[[bin]]` path) shares the package's crate name, but its `crate::` is
    // the binary: an item of the package's library is reached through the library, as from another crate, and an
    // item of a binary is seen from nowhere else.
    let current_in_bin = in_crate && cache.in_bin_only(ws, current_file);
    // An item of any binary (this package's or another's) is reached from that binary only.
    let def_in_bin = cache.in_bin_only(ws, &def.to_string_lossy());
    let key = format!("{in_crate}:{current_in_bin}:{def_in_bin}:{full}");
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
        "std" | "core" | "alloc" if !in_crate => std_path(krate, &full, current_file),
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
    cache.roots.insert(key, found.clone());
    found
}

/// The path a `use` of a std, core or alloc item `full` writes from `current_file`: by `std::` where std re-exports
/// the module (`core::cmp` is `std::cmp`), else by the crate that defines it; in a `#![no_std]` crate, never `std::`.
fn std_path(krate: &str, full: &str, current_file: &str) -> Option<String> {
    let library = sysroot_rust_src()?.join("library");
    let path = public_path(&library.join(krate).join("src/lib.rs"), full)?;
    if krate == "std" || is_no_std(Path::new(current_file)) {
        return Some(path);
    }
    let module = path.split("::").nth(1)?;
    let std_lib = std::fs::read_to_string(library.join("std/src/lib.rs")).ok()?;
    let reexported = super::use_tree::level_uses(&std_lib, (0, std_lib.len()))
        .iter()
        .any(|(_, tree)| super::use_tree::use_leaves(tree).iter().any(|l| l.path == format!("core::{module}") || l.path == format!("alloc_crate::{module}")));
    Some(if reexported { path.replacen(&format!("{krate}::"), "std::", 1) } else { path })
}

/// Whether the crate of `file` is `#![no_std]`.
fn is_no_std(file: &Path) -> bool {
    crate_root(file).and_then(|r| std::fs::read_to_string(r).ok()).is_some_and(|t| t.contains("#![no_std]"))
}

/// Whether `file` is the root of a crate, so that `super` names no module from it: of one of its package's crates (a
/// library, a binary, an example, a test, a bench or the build script), or a file of no package (`rustc file.rs`).
pub(super) fn is_crate_root(file: &Path) -> bool {
    let Some(dir) = package_dir(file) else { return true };
    let conventional = file.strip_prefix(dir).is_ok_and(|rel| {
        let parts: Vec<_> = rel.iter().filter_map(|p| p.to_str()).collect();
        matches!(parts.as_slice(), ["build.rs"] | ["examples" | "tests" | "benches", _] | ["examples" | "tests" | "benches", _, "main.rs"])
    });
    conventional || lib_root(file).as_deref() == Some(file) || bin_root_of(file).is_some()
}

/// The root file of the package above `file`: its library's, else `src/main.rs`.
fn crate_root(file: &Path) -> Option<PathBuf> {
    lib_root(file).or_else(|| Some(package_dir(file)?.join("src/main.rs")).filter(|p| p.is_file()))
}

fn package_dir(file: &Path) -> Option<&Path> {
    file.ancestors().skip(1).find(|d| d.join("Cargo.toml").is_file())
}

/// The library root of the package above `file`: its `Cargo.toml`'s `[lib] path`, else `src/lib.rs`.
fn lib_root(file: &Path) -> Option<PathBuf> {
    let dir = package_dir(file)?;
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    let lib_path = manifest.split("[lib]").nth(1).and_then(|sec| {
        let sec = sec.split("\n[").next().unwrap_or(sec);
        sec.lines().find_map(|l| l.trim().strip_prefix("path").map(str::trim).and_then(|v| v.strip_prefix('=')).map(|v| v.trim().trim_matches('"').to_string()))
    });
    [lib_path.map(|p| dir.join(p)), Some(dir.join("src/lib.rs"))].into_iter().flatten().find(|p| p.is_file())
}

/// `file` itself when it is the root of a binary target: `src/main.rs`, `src/bin/<name>.rs`, `src/bin/<name>/main.rs`,
/// or the `path` of a `[[bin]]` of the package's `Cargo.toml`; `None` for a module of a binary.
fn bin_root_of(file: &Path) -> Option<PathBuf> {
    let dir = package_dir(file)?;
    let rel = file.strip_prefix(dir).ok()?.to_string_lossy().replace('\\', "/");
    let parts: Vec<&str> = rel.split('/').collect();
    let conventional = rel == "src/main.rs" || matches!(parts.as_slice(), ["src", "bin", f] if f.ends_with(".rs")) || matches!(parts.as_slice(), ["src", "bin", _, "main.rs"]);
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    let declared = manifest.split("[[bin]]").skip(1).any(|sec| {
        let sec = sec.split("\n[").next().unwrap_or(sec);
        sec.lines()
            .filter_map(|l| l.trim().strip_prefix("path")?.trim().strip_prefix('=').map(|v| v.trim().trim_matches('"').trim_start_matches("./").to_string()))
            .any(|p| p == rel)
    });
    (conventional || declared).then(|| file.to_path_buf())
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
    pub(super) fn with_parent_of(mut self, ws: &ridx_format::WorkspaceIndex, file: &str) -> Self {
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
    let rel = s.path.strip_prefix(s.crate_name).and_then(|r| r.strip_prefix("::")).unwrap_or(s.path);
    rel.rsplit_once("::").map_or("", |(m, _)| m)
}

/// What `import_path` learned during one completion: the public path found per definition path, and whether a file
/// lies in a binary only (asked once per file, not once per candidate).
#[derive(Default)]
pub(super) struct ImportCache {
    roots: HashMap<String, Option<String>>,
    bin_only: HashMap<String, bool>,
    crate_roots: HashMap<String, Option<PathBuf>>,
}

impl ImportCache {
    fn in_bin_only(&mut self, ws: &ridx_format::WorkspaceIndex, file: &str) -> bool {
        *self.bin_only.entry(file.to_string()).or_insert_with(|| ws.file_in_bin_only(file))
    }

    /// The root file of the crate of `s` as its index records it (the unit's first file), for an item in `def`: a crate
    /// can take its modules from another package's sources (`crates/core/src/lib.rs` with
    /// `#[path = "../../../src/api/mod.rs"] pub mod api;`), and the package above `def` is not its root then.
    fn crate_root_of(&mut self, ws: &ridx_format::WorkspaceIndex, s: &WorkspaceSymbol<'_>, def: &Path) -> Option<PathBuf> {
        let key = format!("{}\0{}", s.crate_name, s.unit_key.unwrap_or_default());
        self.crate_roots
            .entry(key)
            .or_insert_with(|| {
                let mut of_crate = ws.readers().iter().filter(|r| r.crate_name() == s.crate_name).peekable();
                let first = of_crate.peek().copied();
                let reader = of_crate.find(|r| s.unit_key.is_some_and(|u| r.unit_key() == u)).or(first)?;
                let root = Path::new(reader.get_file(0));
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
