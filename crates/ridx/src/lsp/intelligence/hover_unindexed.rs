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
use crate::lsp::navigation::unsaved_name::UnsavedName;
use crate::lsp::protocol::PositionConverter;
use crate::overlay::{DocumentOverlay, OverlayDefinition, OverlayManager};
use ridx_format::{DefKind, ResolvedDefinition, WorkspaceHover, WorkspaceIndex};
use serde_json::{json, Value};

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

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
    let text: Vec<char> = line_text.chars().collect();
    let at = (col.saturating_sub(1) as usize).min(text.len());
    let mut s = at;
    while s > 0 && is_ident(text[s - 1]) {
        s -= 1;
    }
    let mut e = at;
    while e < text.len() && is_ident(text[e]) {
        e += 1;
    }
    if s == e || text[s].is_ascii_digit() {
        return None;
    }
    let name: String = text[s..e].iter().collect();
    let def = if s > 0 && text[s - 1] == '.' && (s < 2 || text[s - 2] != '.') {
        method_def(ws, file, overlay.filter(|_| edited)?, line, e as u32 + 1, &name, overlay_mgr)?
    } else {
        match UnsavedName::at(ws, overlay_mgr, conv, file, line, s as u32 + 1) {
            Some(UnsavedName { def: Some(def), .. }) => def,
            Some(UnsavedName { place: Some(at), .. }) => return new_declaration_hover(ws, overlay_mgr, at.file.to_str()?, at.line, at.col),
            _ => path_def(ws, file, &text[..s], &name, edited).filter(|d| !text[e..].starts_with(&[':', ':']) || ridx_format::is_type_or_module(d.kind))?,
        }
    };
    let hover = WorkspaceHover { definition: Some(def), inferred_type: None };
    Some(format_hover_full(&hover, Some(ws), Some(overlay_mgr), Some(conv), Some(file), HoverCursor::default()))
}

/// The hover of what only the open buffer of `file` has: an item's declaration as it is written there, a binding with the
/// type inferred for it.
pub(super) fn declaration_hover(ws: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, file: &str, def: &OverlayDefinition) -> Value {
    if let Some(typed) = ws.filter(|_| def.kind == DefKind::Local).and_then(|ws| new_binding_hover(ws, overlay_mgr, file, def)) {
        return typed;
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
fn new_declaration_hover(ws: &WorkspaceIndex, overlay_mgr: &OverlayManager, file: &str, line: u32, col: u32) -> Option<Value> {
    if let Some(def) = overlay_mgr.find_definition_at(file, line, col) {
        return Some(declaration_hover(Some(ws), overlay_mgr, file, &def));
    }
    let text = overlay_mgr.get(file)?.text.lines().nth(line.checked_sub(1)? as usize)?;
    let declaration = text.trim().trim_end_matches(['{', ',', ';']).trim_end();
    Some(json!({ "contents": { "kind": "markdown", "value": format!("```rust\n{declaration}\n```") } }))
}

/// The method `name` of the receiver before the `.`, from the receiver's inferred type.
fn method_def<'a>(
    ws: &'a WorkspaceIndex,
    file: &str,
    overlay: &DocumentOverlay,
    line: u32,
    end_col: u32,
    name: &str,
    overlay_mgr: &OverlayManager,
) -> Option<ResolvedDefinition<'a>> {
    let off = overlay.line_char_col_to_byte(line, end_col) as u32;
    let db = crate::lsp::navigation::live_db_for(ws);
    let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
    let cand = db.dot_completion(ws, file, off, Some(overlay_mgr)).cands.into_iter().find(|c| c.label == name)?;
    let loc = cand.def_location?;
    ws.find_definition_at(loc.file.to_str()?, loc.line, loc.col).filter(|d| d.name.rsplit("::").next() == Some(name))
}

/// The item a path ending in `name` names: `std::fs::metadata`, `crate::a::b` or `dep_crate::Item` through the index
/// (inside a `use a::b::{X, Y}` group too), and, when `bare` is allowed, a bare name through the one item so named in
/// the file's crate.
fn path_def<'a>(ws: &'a WorkspaceIndex, file: &str, before: &[char], name: &str, bare: bool) -> Option<ResolvedDefinition<'a>> {
    // In a `{..}` group of a `use`, the path continues before the brace.
    let mut before = before;
    if let Some(b) = before.iter().rposition(|&c| c == '{').filter(|&b| b >= 2 && before[b - 2..b] == [':', ':']) {
        if before[b + 1..].iter().all(|&c| is_ident(c) || c == ',' || c == ' ' || c == ':') && !before[b + 1..].ends_with(&[':', ':']) {
            before = &before[..b];
        }
    }
    let mut segs: Vec<String> = Vec::new();
    let mut i = before.len();
    while i >= 2 && before[i - 1] == ':' && before[i - 2] == ':' {
        let mut j = i - 2;
        while j > 0 && is_ident(before[j - 1]) {
            j -= 1;
        }
        if j == i - 2 {
            return None; // generics or a leading `::`
        }
        segs.push(before[j..i - 2].iter().collect());
        i = j;
    }
    segs.reverse();
    if segs.is_empty() {
        if !bare {
            return None;
        }
        let krate = ws.crate_name_for_file(file);
        let mut found = ws.exact_symbols_by_name(name).into_iter().filter(|s| !matches!(s.kind, DefKind::Local | DefKind::Field) && krate.is_some_and(|k| s.crate_name == k));
        let only = found.next()?;
        return found.next().is_none().then(|| ws.find_definition_by_path(only.path)).flatten();
    }
    // A path from a crate, as a `use` writes it, or from a module of the file that has the name of one.
    let first = segs[0].as_str();
    let is_crate = matches!(first, "std" | "core" | "alloc" | "crate") || ws.readers().iter().any(|r| r.crate_name() == first);
    if is_crate {
        ws.resolve_qualifier(file, &format!("{}::{name}", segs.join("::")))
    } else {
        None
    }
}
