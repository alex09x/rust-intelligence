/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the `use`s written in a file import, by their paths.

use ridx_format::{item_path, DefKind, WorkspaceIndex, WorkspaceSymbol};
use std::collections::HashMap;
use std::path::PathBuf;

/// The names the module level at a cursor already sees imported (its own `use`s, and the file's through a `use super::*;`
/// of an inline module), read once for a completion: read again for each of
/// its thousands of candidates, they took about two thirds of a completion of `p` in a 3,000-line file (1.7 s).
pub(super) struct ImportedAt {
    /// Each name the module level imports, with what its `use`s name by it.
    names: HashMap<String, Vec<Named>>,
    /// The file imports everything of the module above it (`use super::*;` at its top), and the level typed at sees it.
    globs_parent: bool,
    /// That module (crate-relative, `""` for the crate root), once `with_parent_of` read it from the index.
    parent: Option<String>,
}

/// What a `use` of a name names: the path as written, until `with_targets` has read it from the index.
enum Named {
    Written(String),
    /// The definition the path reaches, by its file and the line it starts at (as a workspace symbol has them).
    Item {
        file: PathBuf,
        line: u32,
    },
    /// A path the index does not read (`self::`, `super::`, a module's relative path it cannot find).
    Unknown,
}

impl Named {
    fn is_item(&self, s: &WorkspaceSymbol<'_>) -> bool {
        matches!(self, Named::Item { file, line } if *file == s.resolved_path() && *line == s.span.start_line)
    }
}

impl ImportedAt {
    pub(super) fn new(doc: &str, cursor: usize) -> Self {
        let level = super::use_tree::level_at(doc, cursor);
        let file = (0, doc.len());
        let mut leaves = super::use_tree::level_leaves(doc, level);
        let inner_globs = level.0 > 0 && super::use_tree::level_globs_super(doc, level);
        if inner_globs {
            leaves.extend(super::use_tree::level_leaves(doc, file));
        }
        let mut names: HashMap<String, Vec<Named>> = HashMap::new();
        for leaf in leaves {
            if let Some(name) = leaf.name {
                names.entry(name).or_default().push(Named::Written(leaf.path));
            }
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

    /// Reads from the index the definition each `use` of the module names, `crate::` being `current_crate`.
    pub(super) fn with_targets(mut self, ws: &WorkspaceIndex, current_crate: Option<&str>) -> Self {
        for named in self.names.values_mut().flatten() {
            let resolved = match named {
                Named::Written(path) => resolve_written(ws, path, current_crate),
                _ => continue,
            };
            *named = resolved;
        }
        self
    }

    /// Whether the `use`s of the module level import `s`'s name from `s` itself: one of them names the item, or none of
    /// them could be read, in which case the name alone is taken as the item (as before). Another item of the same name
    /// is not imported by a `use` of this name: a `use zero::build;` does not bring in `one::build`.
    pub(super) fn imports_item(&self, s: &WorkspaceSymbol<'_>) -> bool {
        self.names.get(s.name).is_some_and(|named| named.iter().any(|n| n.is_item(s)) || named.iter().all(|n| !matches!(n, Named::Item { .. })))
    }

    /// Whether `s` is in scope as it is: the level imports it, or the `use super::*;` of the file brings in the module
    /// that defines it. `OrderKind` of `api::orders`, typed in `api/orders/stream.rs`, was not offered at all: no `use`
    /// of it was found, from a crate root that takes `api` from elsewhere by `#[path]`.
    pub(super) fn sees(&self, s: &WorkspaceSymbol<'_>, current_crate: Option<&str>) -> bool {
        self.imports_item(s) || self.parent.as_deref().is_some_and(|m| current_crate == Some(s.crate_name) && module_of(s) == m)
    }
}

/// The definition that the path a `use` writes reaches in the index, `None` when the index cannot read the path or it
/// is a `use` itself: `zero::build`, `crate::util::helper` of the file's crate, `util::helper` of a module of the crate.
fn resolve_written(ws: &WorkspaceIndex, written: &str, current_crate: Option<&str>) -> Named {
    let written = written.trim_start_matches("::");
    let candidates = match (written.strip_prefix("crate::"), current_crate) {
        (Some(rest), Some(krate)) => vec![format!("{krate}::{rest}")],
        (Some(_), None) => vec![],
        _ if written.starts_with("self::") || written.starts_with("super::") => vec![],
        _ => current_crate.map_or_else(|| vec![written.to_string()], |krate| vec![written.to_string(), format!("{krate}::{written}")]),
    };
    candidates
        .iter()
        .find_map(|path| ws.find_definition_by_path(path).filter(|def| def.kind != DefKind::Use))
        .map_or(Named::Unknown, |def| Named::Item { file: def.resolved_path(), line: def.start_line })
}

/// The crate-relative module `s` is declared in (`""` at the crate root).
fn module_of<'a>(s: &WorkspaceSymbol<'a>) -> &'a str {
    item_path::to_root(s.path, s.crate_name).rsplit_once("::").map_or("", |(m, _)| m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_an_inline_module_sees_the_imports_of_the_file_by_its_glob() {
        let tests = "use std::collections::HashSet;\nmod tests {\n    use super::*;\n    use crate::x::Flat;\n    fn t() {}\n}\n";
        let at = tests.find("fn t").unwrap();
        assert!(ImportedAt::new(tests, at).names.contains_key("Flat"));
        assert!(ImportedAt::new(tests, at).names.contains_key("HashSet"), "the file's import, through `use super::*`");
        assert!(!ImportedAt::new(tests, 0).names.contains_key("Flat"));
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
