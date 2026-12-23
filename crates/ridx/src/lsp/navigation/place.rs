/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where a definition is now, as a location of the protocol: the index has the lines it compiled, an open buffer or the
//! file on disk may have changed since.

use super::{module_file, type_definition_parse};
use crate::live::LiveLocation;
use crate::lsp::protocol::{path_to_uri, PositionConverter};
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{DefKind, ResolvedDefinition, WorkspaceIndex};
use serde_json::{json, Value};

/// A 1-based line, and in it a character column (from 1) of the index or a UTF-16 one (from 0) of the protocol.
type Position = (u32, u32);

fn location(file: &str, (start_line, start_char): Position, (end_line, end_char): Position) -> Value {
    json!({
        "uri": path_to_uri(file),
        "range": {
            "start": { "line": start_line.saturating_sub(1), "character": start_char },
            "end": { "line": end_line.saturating_sub(1), "character": end_char }
        }
    })
}

/// The place of a definition of the index: the file of a module, the name of anything else. `None` when its line was
/// changed since.
pub(super) fn of_definition(ws: &WorkspaceIndex, def: &ResolvedDefinition<'_>, overlays: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
    let path = type_definition_parse::on_disk(def.resolved_path());
    if matches!(def.kind, DefKind::Mod | DefKind::Use | DefKind::ExternCrate) && !def.name.is_empty() {
        if let Some(file) = module_file::resolve_backing_module_file(ws, def, &path).as_deref().and_then(|p| p.to_str()) {
            return Some(location(file, (1, 0), (1, 0)));
        }
    }
    of_name(ws, path.to_str().unwrap_or(def.file), def.name, (def.start_line, def.start_col), (def.end_line, def.end_col), overlays, conv)
}

/// The place of `name`, which the index has in `file` from `start` to `end` (1-based lines and character columns). `None`
/// when its line was changed since.
pub(super) fn of_name(ws: &WorkspaceIndex, file: &str, name: &str, start: Position, end: Position, overlays: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
    if let Some(open) = overlays.get(file).filter(|o| o.is_dirty()) {
        let (start, end) = (open.map_compiled_to_live(start.0, start.1)?, open.map_compiled_to_live(end.0, end.1)?);
        let is_there = is_def_valid_in_overlay(open, name, start.0, end.0);
        return is_there.then(|| location(file, (start.0, open.char_col_to_utf16_col(start.0, start.1)), (end.0, open.char_col_to_utf16_col(end.0, end.1))));
    }
    // Changed on disk since it was indexed: the lines it has now; a definition on a line changed since is not where the
    // index saw it.
    let moved = ws.source_hash_for_file(file).and_then(|h| crate::indexer::source_snapshots::disk_line_map(file, h));
    let on_disk = |l: u32| moved.as_ref().map_or(Some(l), |m| m.to_live(l));
    let start = (on_disk(start.0).filter(|&l| l > 0)?, start.1);
    let end = on_disk(end.0).map_or(start, |l| (l, end.1));
    Some(location(file, (start.0, conv.char_col_to_utf16_col(file, start.0, start.1)), (end.0, conv.char_col_to_utf16_col(file, end.0, end.1))))
}

/// `def` with the lines it has in its file as it is now: the open buffer, or the file on disk. For reading its declaration
/// and its docs there; when its own line was changed since the index compiled it, the line it most likely is.
pub(crate) fn as_of_now<'a>(ws: Option<&WorkspaceIndex>, def: &ResolvedDefinition<'a>, overlays: Option<&OverlayManager>) -> ResolvedDefinition<'a> {
    let path = type_definition_parse::on_disk(def.resolved_path());
    let file = path.to_str().unwrap_or(def.file);
    let lines = match overlays.and_then(|o| o.get(file)) {
        Some(open) if open.is_dirty() => open.line_map(),
        Some(_) => None,
        None => ws.and_then(|w| w.source_hash_for_file(file)).and_then(|h| crate::indexer::source_snapshots::disk_line_map(file, h)),
    };
    let now = |line: u32| lines.as_ref().map_or(line, |m| m.near_live(line));
    let start_line = now(def.start_line);
    ResolvedDefinition { start_line, end_line: now(def.end_line).max(start_line), ..def.clone() }
}

/// A place the live layer names: in an open buffer as it is now, or in the text the index compiled.
pub(super) fn of_live(ws: &WorkspaceIndex, loc: &LiveLocation, overlays: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
    let file = loc.file.to_str()?;
    let mut position = |line: u32, col: u32| -> Option<Position> {
        if let Some(open) = overlays.get(file) {
            let (line, col) = if !loc.live && open.is_dirty() { open.map_compiled_to_live(line, col)? } else { (line, col) };
            return Some((line, open.char_col_to_utf16_col(line, col)));
        }
        let line = ws.source_hash_for_file(file).and_then(|h| crate::indexer::source_snapshots::disk_line_map(file, h)).map_or(Some(line), |m| m.to_live(line))?;
        Some((line, conv.char_col_to_utf16_col(file, line, col)))
    };
    let (start, end) = (position(loc.line, loc.col)?, position(loc.end_line, loc.end_col)?);
    Some(location(file, start, end))
}

fn is_ident_on_line(text: &str, line_starts: &[usize], line_1based: u32, name: &str) -> bool {
    let line_idx = line_1based.saturating_sub(1) as usize;
    let Some(&start) = line_starts.get(line_idx) else { return false };
    let end = line_starts.get(line_idx + 1).map_or(text.len(), |&e| e.min(text.len()));
    let Some(line) = text.get(start..end) else { return false };
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(name).any(|(i, _)| !line[..i].ends_with(is_word) && !line[i + name.len()..].starts_with(is_word))
}

/// Whether `name` is still on the lines a definition was mapped to.
fn is_def_valid_in_overlay(target_ov: &DocumentOverlay, name: &str, start_line: u32, end_line: u32) -> bool {
    let last = std::cmp::min(start_line + 3, end_line.max(start_line));
    (start_line..=last).any(|line| is_ident_on_line(&target_ov.text, &target_ov.line_starts, line, name))
}
