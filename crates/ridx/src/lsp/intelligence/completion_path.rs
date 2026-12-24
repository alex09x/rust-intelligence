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
use super::completion_keywords::keyword_items;
use super::completion_scope::NamesInScope;
use super::completion_use::InUse;
use super::fallback_completion::try_fallback_completion;
use super::live_completion::live_dot_items;
use super::owner_completion::{crate_root_items, named_before_colons, try_owner_completion, BeforeColons, OwnerCompletionContext};
use crate::live::NameAt;
use crate::lsp::navigation::{byte_offset_from_conv_or_overlay, live_db_for};
use crate::lsp::protocol::PositionConverter;
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{DefKind, WorkspaceIndex};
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
    let named = named_before_colons(ws, overlays, conv, typed.file, line, up_to_path);
    let in_line = if in_use.is_some() { up_to_path } else { typed.line_slice };
    // What the items of a module are to the code depends on where that is.
    let is_type = matches!(&named, BeforeColons::Indexed(def) if def.kind != DefKind::Mod);
    let module = || live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).module_path(ws, typed.file, typed.cursor_byte as u32, Some(overlays));
    let ctx = OwnerCompletionContext { module: (!is_type).then(module).flatten(), ..context(typed, path, (line, in_line), named) };
    let known = crate_root_items(ws, &ctx).or_else(|| Some((try_owner_completion(ws, &ctx)?, false)));
    let (mut items, is_capped) = known.unwrap_or_else(|| try_fallback_completion(ws, &ctx, typed.overlay));
    // In `use std::{se` the module of the path itself can be named.
    if let Some(text) = typed.text.filter(|_| in_use.is_some() && typed.code.trim_end().ends_with(['{', ','])) {
        items.extend(keyword_items(text, typed.cursor_byte, false, || false));
    }
    list(items, is_capped)
}
