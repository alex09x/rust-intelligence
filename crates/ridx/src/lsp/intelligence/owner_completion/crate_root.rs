/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Completion after a crate (`serde::`, `::serde::`, `crate::`): the items at its root, also those its `use`s bring in,
//! and nothing of its modules. A module of the crate that has the crate's name is one of these items.

use super::{extract_colon_qualifier, item, BeforeColons, OwnerCompletionContext, MAX_COMPLETION_ITEMS};
use crate::lsp::intelligence::completion_macro::kind_of;
use crate::lsp::intelligence::completion_spelling::starts_with;
use crate::lsp::intelligence::syntax_pos::{classify_colon_position, is_def_allowed_in_position};
use ridx_format::{item_path, WorkspaceIndex};
use serde_json::Value;
use std::collections::HashSet;

/// The items after the crate the qualifier is, and whether there are more than one answer holds. `None` when the
/// qualifier is no crate, or the index says nothing about its root.
pub fn crate_root_items(ws: &WorkspaceIndex, ctx: &OwnerCompletionContext<'_>) -> Option<(Vec<Value>, bool)> {
    if !ctx.is_colon {
        return None;
    }
    let path = extract_colon_qualifier(ctx.trimmed_before);
    let root = match &ctx.named {
        BeforeColons::New => return None,
        BeforeColons::Indexed(def) if !ws.is_crate_root(def) || matches!(def.path, "core" | "alloc" | "std") => return None,
        BeforeColons::Indexed(def) => def.reader_idx?,
        BeforeColons::Unknown => ws.crate_at_path_start(ctx.file, &path)?,
    };
    let inside = matches!(path.split("::").next(), Some("crate" | "self" | "super")) || ws.reader_index_for_file(ctx.file) == Some(root);
    let at_root = ws.items_at_root(root, inside);
    if at_root.is_empty() {
        return None;
    }
    let position = classify_colon_position(ctx.trimmed_before);
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for (name, def) in at_root {
        if !starts_with(name, ctx.prefix) || !is_def_allowed_in_position(def.kind, position) {
            continue;
        }
        let krate = def.reader_idx.and_then(|i| ws.readers().get(i)).map_or("", |r| r.crate_name());
        let detail = format!("{} (in {})", def.signature.unwrap_or(def.name), item_path::full(def.path, krate));
        let item = item::with_decl(item::item(name, item::def_note(&def, None).as_deref(), kind_of(def.kind, def.signature, !inside), &detail), &def);
        if seen.insert(item::item_key(&item)) {
            if items.len() == MAX_COMPLETION_ITEMS {
                return Some((items, true));
            }
            items.push(item);
        }
    }
    item::number_sort_text(&mut items);
    Some((items, false))
}
