/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The items of the index for a name being typed: those of other modules and crates, each with the `use` that brings it in.

use super::completion_builtin::is_value_kind;
use super::completion_edits::mark_decl;
use super::completion_import::{import_path, is_importable, ImportCache, PRELUDE};
use super::completion_macro::kind_of;
use super::completion_scope::{seen_as, NamesInScope};
use super::imported_at::ImportedAt;
use super::use_place::UsePlace;
use crate::live::ModuleLevel;
use crate::lsp::navigation::type_definition_parse::on_disk;
use ridx_format::{is_type_or_module, DefKind, WorkspaceIndex};
use ridx_syntax::sema_fn::norm_ident;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;

/// How many items are added before the client is told to ask again for a longer name.
const MAX_ADDED: usize = 100;

/// Where a name is typed.
pub(super) struct Typed<'a> {
    pub file: &'a str,
    /// The text of the file, and whether it is open: its own items are in the list then.
    pub text: &'a str,
    pub is_open: bool,
    pub cursor_byte: usize,
    /// The name so far, without `r#`.
    pub prefix: &'a str,
    /// Only a type can stand there.
    pub is_type: bool,
}

/// Adds the items that can be written at `typed` to `items`, in the module with the names of `level` and `scope`. A name in
/// `seen` (see [`seen_as`]) is taken. Returns whether there are more.
pub(super) fn add_symbols(
    ws: &WorkspaceIndex,
    typed: &Typed<'_>,
    level: Option<ModuleLevel>,
    scope: Option<&NamesInScope<'_>>,
    seen: &mut HashSet<String>,
    items: &mut Vec<Value>,
) -> bool {
    let file = typed.file;
    let current_crate = ws.crate_name_for_file(file);
    let symbols = if typed.prefix.is_empty() { ws.search_local_symbols(typed.prefix) } else { ws.search_symbol_names(typed.prefix) };
    // An import goes to the module level the name is typed at (`mod tests { … }` has its own).
    let mut import_cache = ImportCache::for_file(ws, file, level);
    let imported_here = ImportedAt::new(typed.text, typed.cursor_byte).with_parent_of(ws, file).with_targets(ws, current_crate);
    let use_place = UsePlace::at(typed.text, typed.cursor_byte);
    let (mut seen_imports, most) = (HashSet::new(), items.len() + MAX_ADDED);

    for s in symbols {
        let resolved = s.resolved_path();
        let is_same_file = resolved.to_str().unwrap_or(s.file) == file || s.file == file;
        if (typed.is_open && is_same_file) || (typed.is_type && is_value_kind(s.kind)) {
            continue;
        }
        // Only what a name brings in: no impl block, associated item, field, local or another module's import.
        if !is_importable(ws, &s) {
            continue;
        }
        let in_scope = match scope {
            // In the list already.
            Some(scope) if scope.has(&s) => continue,
            // A `use` that leads nowhere in the index is taken for one of the first item of the name.
            Some(scope) => !scope.knows(s.name) && imported_here.imports_item(&s),
            None => is_same_file || is_symbol_in_current_module(file, s.file) || imported_here.sees(&s, current_crate),
        };
        // A name from elsewhere comes with its `use`, by a path that surely reaches it; the item a `use` of the file names is
        // offered as it is, without a second, clashing import. Another item of that name is no candidate.
        let path = if in_scope {
            None
        } else if import_cache.is_name_taken(s.name, s.kind) {
            continue;
        } else {
            match import_path(&s, current_crate, file, ws, &mut import_cache) {
                Some(path) => Some(path),
                None => continue,
            }
        };
        let needs_use = path.as_ref().is_some_and(|path| !path.starts_with(PRELUDE));
        // `mod a { fn f() {} }` has no line for the `use` that the name needs.
        if needs_use && use_place.is_none() {
            continue;
        }
        // A function and a module can share a path: one `use` brings in both, and each is a name to complete. In the standard
        // library the second is a macro that needs no `use` (`std::vec` and `vec!`, `Debug` and its derive).
        let of_std = matches!(s.crate_name, "std" | "core" | "alloc");
        let namespace = (!of_std).then_some((s.kind == DefKind::Macro, is_type_or_module(s.kind)));
        let name = seen_as(norm_ident(s.name), s.kind);
        let is_new = if in_scope { seen.insert(name) } else { !seen.contains(&name) && seen_imports.insert((path.clone(), namespace)) };
        if !is_new {
            continue;
        }
        let path = path.unwrap_or_default();
        let detail = s.signature.unwrap_or(s.path);
        let kind = kind_of(s.kind, s.signature, current_crate != Some(s.crate_name));
        let mut item = json!({ "label": s.name, "kind": kind, "detail": detail });
        mark_decl(&mut item, &on_disk(resolved), s.span.start_line());
        if let Some(edit) = use_place.as_ref().filter(|_| needs_use).map(|place| place.edit(&path)) {
            // The editor shows `detail` next to the name, so the same name by several paths reads `HashSet
            // (use std::collections::HashSet)`. Zed adds the space, and parentheses unless `detail` has them.
            item["labelDetails"] = json!({ "detail": format!("(use {path})"), "description": detail });
            item["additionalTextEdits"] = json!([edit]);
            // The import in rust-analyzer's shape too, for tools that read it there (prod-code, issue #8).
            item["data"]["imports"] = json!([{ "full_import_path": path, "imported_name": s.name }]);
        }
        items.push(item);
        if items.len() >= most {
            return true;
        }
    }
    false
}

fn is_symbol_in_current_module(cur_file: &str, sym_file: &str) -> bool {
    let (p_cur, p_sym) = (Path::new(cur_file), Path::new(sym_file));
    p_cur == p_sym || (p_cur.parent() == p_sym.parent() && p_cur.parent().is_some() && p_cur.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s == "mod" || s == "lib"))
}
