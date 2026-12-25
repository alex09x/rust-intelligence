/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What follows a receiver or a path: after `.` the members of a type, after `::` what a crate, a module or a type has, also in a
//! group of a `use` that the path stands before.

use super::completion::CompletionList;
use super::completion_edits::{mark_decl, DECL_KEY};
use super::completion_keywords::keyword_items;
use super::completion_scope::{declared_at, NamesInScope};
use super::completion_spelling::starts_with;
use super::completion_use::InUse;
use super::fallback_completion::try_fallback_completion;
use super::live_completion::live_dot_items;
use super::owner_completion::{crate_root_items, item, named_before_colons, try_owner_completion, BeforeColons, OwnerCompletionContext};
use super::syntax_pos::{classify_colon_position, is_def_allowed_in_position, SyntaxPosition};
use crate::live::{NameAt, PathName};
use crate::lsp::navigation::{byte_offset_from_conv_or_overlay, live_db_for};
use crate::lsp::protocol::{lsp_completion_kind, PositionConverter};
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{DefKind, WorkspaceIndex};
use ridx_syntax::sema_fn::norm_ident;
use serde_json::{json, Value};
use std::collections::HashSet;

/// Where a name is typed.
pub(super) struct TypedAt<'a> {
    pub file: &'a str,
    pub overlay: Option<&'a DocumentOverlay>,
    /// The text of the file, and the byte of the cursor in it.
    pub text: Option<&'a str>,
    pub cursor_byte: usize,
    /// The cursor, from 1, and its line up to it.
    pub line: u32,
    pub col: u32,
    pub line_slice: &'a str,
    /// The text before the name, and the same without comments and strings.
    pub before: &'a str,
    pub code: &'a str,
    /// The name so far, without `r#`.
    pub prefix: &'a str,
}

fn context<'a>(typed: &TypedAt<'a>, trimmed_before: &'a str, (line_1based, line_slice): (u32, &'a str), named: BeforeColons<'a>) -> OwnerCompletionContext<'a> {
    OwnerCompletionContext {
        file: typed.file,
        line_1based,
        line_slice,
        prefix: typed.prefix,
        is_dot: trimmed_before.ends_with('.'),
        is_colon: !trimmed_before.ends_with('.'),
        trimmed_before,
        overlay_text: typed.overlay.map(|o| o.text.as_str()),
        is_dirty: typed.overlay.is_some_and(|o| o.is_dirty()),
        named,
        module: None,
        position: SyntaxPosition::Any,
    }
}

fn list(items: Vec<Value>, is_capped: bool) -> CompletionList {
    json!({ "isIncomplete": is_capped, "items": items }).into()
}

/// The members of the receiver that the line up to the name, `receiver`, ends with. Its inferred type decides, and where that is not
/// known the index.
pub(super) fn after_dot(ws: &WorkspaceIndex, typed: &TypedAt<'_>, receiver: &str, overlays: &OverlayManager, conv: &mut PositionConverter) -> CompletionList {
    let ctx = context(typed, receiver, (typed.line, typed.line_slice), BeforeColons::default());
    let cursor = byte_offset_from_conv_or_overlay(typed.file, typed.line, typed.col, overlays, conv);
    if let Some(items) = cursor.and_then(|at| live_dot_items(ws, &ctx, at, overlays)) {
        return CompletionList { response: json!({ "isIncomplete": false, "items": items }), is_by_type: true };
    }
    match try_owner_completion(ws, &ctx) {
        Some(items) => list(items, false),
        None => {
            let (items, is_capped) = try_fallback_completion(ws, &ctx, typed.overlay);
            list(items, is_capped)
        }
    }
}

/// The item for `found`, a name behind a path in code of the crate `here`.
fn item_behind(ws: &WorkspaceIndex, here: Option<&str>, found: &PathName, overlays: &OverlayManager) -> Value {
    let (name, target, of_trait) = (&found.name.name, &found.name.target, found.of_trait.as_deref());
    let def = target.indexed.filter(|_| target.place.is_none()).and_then(|(reader, number)| ws.definition_by_number(reader, number));
    if let Some(def) = def {
        return item::behind_path(ws, here, (name, of_trait), &def);
    }
    let note = of_trait.map(item::trait_note);
    let mut item = item::item(name, note.as_deref(), lsp_completion_kind(found.name.kind), found.written.as_deref().unwrap_or(name));
    if let Some(place) = &target.place {
        mark_decl(&mut item, &place.file, place.line);
        let declared_as = declared_at(place, overlays).map(|(own, _)| norm_ident(own)).filter(|own| own != name);
        if let Some(own) = declared_as.filter(|_| item["data"].is_object()) {
            item["data"][DECL_KEY]["name"] = json!(own);
        }
    }
    item
}

/// What the path before the name goes on with: that of the line up to it, `path`, or the one of the `use` that the name is in.
pub(super) fn after_path(ws: &WorkspaceIndex, typed: &TypedAt<'_>, path: &str, in_use: Option<&InUse>, overlays: &OverlayManager, conv: &mut PositionConverter) -> CompletionList {
    let spelled;
    let (path, line, up_to_path) = match in_use {
        Some(InUse::After { path, end }) => {
            let head = &typed.before[..*end];
            spelled = format!("use {path}");
            (spelled.as_str(), head.matches('\n').count() as u32 + 1, head[head.rfind('\n').map_or(0, |at| at + 1)..].trim_end())
        }
        _ => (path, typed.line, path),
    };
    let is_name_or_type = |before: &str| before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '>'));
    if !up_to_path.strip_suffix("::").is_some_and(is_name_or_type) {
        // `::one`
        let scope = NamesInScope::at(ws, typed.file, (typed.cursor_byte, NameAt::AfterColons), overlays, typed.prefix);
        return list(scope.map_or_else(Vec::new, |scope| scope.items(false, overlays, &mut HashSet::new())), false);
    }
    let end = if let Some(InUse::After { end, .. }) = in_use { *end } else { typed.cursor_byte };
    let behind = live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).names_behind(ws, typed.file, end as u32, Some(overlays));
    let position = match behind.is_type {
        Some(true) => SyntaxPosition::Type,
        Some(false) => SyntaxPosition::ExprOrPat,
        None => classify_colon_position(path),
    };
    let here = ws.crate_name_for_file(typed.file);
    let is_offered = |found: &&PathName| starts_with(&found.name.name, typed.prefix) && is_def_allowed_in_position(found.name.kind, position);
    let mut items: Vec<Value> = behind.names.iter().filter(is_offered).map(|found| item_behind(ws, here, found, overlays)).collect();
    let mut is_capped = false;
    if !behind.is_complete {
        // The index knows all of other crates, and code that no crate compiles by its spelling.
        let named = named_before_colons(ws, overlays, conv, typed.file, line, up_to_path);
        let in_line = if in_use.is_some() { up_to_path } else { typed.line_slice };
        // What the items of a module are to the code depends on where that is.
        let is_type = matches!(&named, BeforeColons::Indexed(def) if def.kind != DefKind::Mod);
        let module = || live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).module_path(ws, typed.file, typed.cursor_byte as u32, Some(overlays));
        let ctx = OwnerCompletionContext { module: (!is_type).then(module).flatten(), position, ..context(typed, path, (line, in_line), named) };
        let known = crate_root_items(ws, &ctx).or_else(|| Some((try_owner_completion(ws, &ctx)?, false)));
        let (mut known, is_cut) = known.unwrap_or_else(|| try_fallback_completion(ws, &ctx, typed.overlay));
        // `str` is the module first, and then the type.
        items.retain(|item| known.iter().all(|first| first["label"] != item["label"]));
        known.append(&mut items);
        (items, is_capped) = (known, is_cut);
    }
    item::number_sort_text(&mut items);
    // In `use std::{se` the module of the path itself can be named.
    if let Some(text) = typed.text.filter(|_| in_use.is_some() && typed.code.trim_end().ends_with(['{', ','])) {
        items.extend(keyword_items(text, typed.cursor_byte, false, || false));
    }
    list(items, is_capped)
}
