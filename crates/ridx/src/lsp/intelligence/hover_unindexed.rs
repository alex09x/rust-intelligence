/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Hover on code the index has not compiled yet (a line just typed or pasted, before the reindex): the name under
//! the cursor is resolved over the text as it is now, a method through its receiver's inferred type, and shown as the
//! index's hover for that definition. A name that has no answer there is looked up in the index by its spelling: a path
//! from a crate root, a bare name when the file's crate has one item so named.

use super::hover::{format_hover_full, HoverCursor};
use super::hover_binding::binding_hover;
use super::inlay::binding_type_complete;
use crate::live::LiveLocation;
use crate::lsp::navigation::doc_link::Linked;
use crate::lsp::navigation::primitive;
use crate::lsp::navigation::unsaved_name::UnsavedName;
use crate::lsp::protocol::PositionConverter;
use crate::overlay::{DocumentOverlay, OverlayDefinition, OverlayManager};
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceHover, WorkspaceIndex};
use serde_json::{json, Value};

/// The hover of the name at the 1-based `line`/`col` of `file` (its line `line_text`), from its definition: in an
/// edited buffer (`edited`) any name, else only a path the index keeps no reference for, as in a `use` item.
#[allow(clippy::too_many_arguments)]
pub(super) fn hover_unindexed(
    ws: &WorkspaceIndex,
    file: &str,
    line_text: &str,
    overlay: Option<&DocumentOverlay>,
    edited: bool,
    line: u32,
    col: u32,
    overlay_mgr: &OverlayManager,
    conv: &mut PositionConverter,
) -> Option<Value> {
    let at = line_text.char_indices().nth(col.saturating_sub(1) as usize).map_or(line_text.len(), |(at, _)| at);
    let place = raw_names::token_at(line_text, at)?;
    let (start, _) = raw_names::columns(line_text, &place);
    let (before, token, after) = (&line_text[..place.start], &line_text[place.clone()], &line_text[place.end..]);
    let is_member = before.ends_with('.') && !before.ends_with("..");
    let found = if is_member {
        let name = overlay.filter(|_| edited)?.line_char_col_to_byte(line, start);
        Some(UnsavedName::of_member(ws, overlay_mgr, file, name)?)
    } else {
        UnsavedName::at(ws, overlay_mgr, conv, file, line, start)
    };
    let by_spelling = || {
        let in_comment = super::hover_word::in_comment(overlay, line_text, line, col);
        let def = path_def(ws, file, before, token, edited, in_comment).filter(|d| !after.starts_with("::") || ridx_format::is_type_or_module(d.kind))?;
        Some(UnsavedName { def: Some(def), place: None })
    };
    hover_of(ws, file, found.or_else(by_spelling)?, overlay_mgr, conv)
}

/// The hover of what the link of a doc comment in `file` leads to.
pub(super) fn linked_hover(ws: &WorkspaceIndex, file: &str, linked: Linked<'_>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
    match linked {
        Linked::Item(name) => hover_of(ws, file, name, overlay_mgr, conv),
        Linked::Primitive(name) => Some(primitive::hover_of(&name)),
    }
}

fn hover_of(ws: &WorkspaceIndex, file: &str, found: UnsavedName<'_>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
    let is_edited =
        |at: &LiveLocation| at.live && at.file.to_str().and_then(|file| overlay_mgr.get(file)).is_some_and(|open| open.is_dirty() && open.map_line_to_compiled(at.line).is_none());
    if let Some(at) = found.place.as_ref().filter(|at| found.def.is_none() || is_edited(at)) {
        return new_declaration_hover(ws, overlay_mgr, conv, at.file.to_str()?, at.line, at.col);
    }
    let hover = WorkspaceHover { definition: Some(found.def?), inferred_type: None };
    Some(format_hover_full(&hover, Some(ws), Some(overlay_mgr), Some(conv), Some(file), HoverCursor::default()))
}

/// The hover of what only the open buffer of `file` has: an item's declaration as it is written there, a binding with the
/// type inferred for it.
pub(super) fn declaration_hover(ws: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter, file: &str, def: &OverlayDefinition) -> Value {
    if let Some(typed) = ws.filter(|_| def.kind == DefKind::Local).and_then(|ws| new_binding_hover(ws, overlay_mgr, file, def)) {
        return typed;
    }
    if let Some(item) = ws.and_then(|ws| super::open_item::hover(ws, overlay_mgr, conv, file, def.start_line, def.start_col)) {
        return item;
    }
    let declaration = def.signature.clone().unwrap_or_else(|| format!("{} {}", def.kind.as_str(), def.name));
    json!({ "contents": { "kind": "markdown", "value": format!("```rust\n{declaration}\n```") } })
}

/// The hover of the binding `def` of an open buffer: `let engine: Engine`.
fn new_binding_hover(ws: &WorkspaceIndex, overlay_mgr: &OverlayManager, file: &str, def: &OverlayDefinition) -> Option<Value> {
    let ty = binding_type_complete(ws, overlay_mgr, file, def.start_line, def.start_col).filter(|ty| !ty.contains("{unknown}"))?;
    binding_hover(&overlay_mgr.get(file)?.text, def.start_line.checked_sub(1)?, def.start_col, &ty, &|_, _| None)
}

/// The hover of what the open buffer of `file` declares at 1-based `line`/`col`: an item, a binding, or by its line what
/// the buffer keeps no record of (an enum variant).
fn new_declaration_hover(ws: &WorkspaceIndex, overlay_mgr: &OverlayManager, conv: &mut PositionConverter, file: &str, line: u32, col: u32) -> Option<Value> {
    if let Some(item) = super::open_item::hover(ws, overlay_mgr, conv, file, line, col) {
        return Some(item);
    }
    // Not an item elsewhere that has the same name.
    let is_there = |def: &OverlayDefinition| def.kind == DefKind::Local || (def.start_line, def.start_col) == (line, col);
    if let Some(def) = overlay_mgr.find_definition_at(file, line, col).filter(is_there) {
        return Some(declaration_hover(Some(ws), overlay_mgr, conv, file, &def));
    }
    let text = overlay_mgr.get(file)?.text.lines().nth(line.checked_sub(1)? as usize)?;
    let declaration = text.trim().trim_end_matches(['{', ',', ';']).trim_end();
    Some(json!({ "contents": { "kind": "markdown", "value": format!("```rust\n{declaration}\n```") } }))
}

/// What the index calls the name or path `written`, in a comment or in code.
fn index_form(written: &str, in_comment: bool) -> String {
    if in_comment {
        raw_names::of_bare(written)
    } else {
        raw_names::plain(written).into_owned()
    }
}

/// The item a path ending in `token` names: `std::fs::metadata`, `crate::a::b` or `dep_crate::Item` through the index
/// (inside a `use a::b::{X, Y}` group too), and, when `bare` is allowed, a bare name through the one item so named in
/// the file's crate. A path `in_comment` has its names without `r#`.
fn path_def<'a>(ws: &'a WorkspaceIndex, file: &str, before: &str, token: &str, bare: bool, in_comment: bool) -> Option<ResolvedDefinition<'a>> {
    let name = &index_form(token, in_comment);
    // In a `{..}` group of a `use`, the path continues before the brace.
    let of_group = |c: char| c.is_alphanumeric() || matches!(c, '_' | ',' | ' ' | ':' | '#');
    let before = match before.rsplit_once('{') {
        Some((path, group)) if path.ends_with("::") && group.chars().all(of_group) && !group.ends_with("::") => path,
        _ => before,
    };
    let (rest, path) = before.split_at(raw_names::path_start(before, before.len()));
    if rest.ends_with("::") {
        return None; // generics or a leading `::`
    }
    if path.is_empty() {
        if !bare {
            return None;
        }
        let krate = ws.crate_name_for_file(file);
        let mut found = ws.exact_symbols_by_name(name).into_iter().filter(|s| !matches!(s.kind, DefKind::Local | DefKind::Field) && krate.is_some_and(|k| s.crate_name == k));
        let only = found.next()?;
        return found.next().is_none().then(|| ws.find_definition_by_path(only.path)).flatten();
    }
    // A path from a crate, as a `use` writes it, or from a module of the file that has the name of one.
    let path = index_form(path, in_comment);
    let first = path.split("::").next().unwrap_or_default();
    let is_crate = matches!(first, "std" | "core" | "alloc" | "crate") || ws.readers().iter().any(|r| r.crate_name() == first);
    if is_crate {
        ws.resolve_qualifier(file, &format!("{path}{name}"))
    } else {
        None
    }
}
