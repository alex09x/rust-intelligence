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

use super::{declared, module_file, type_definition_parse};
use crate::live::LiveLocation;
use crate::lsp::position_converter::{Moved, OnDisk};
use crate::lsp::protocol::{path_to_uri, uri_to_path, PositionConverter};
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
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

/// Tells what a line of the indexed text of `file`, which is not open, is on disk now. `None` for one that was changed since.
fn line_on_disk(ws: &WorkspaceIndex, file: &str, conv: &mut PositionConverter) -> impl Fn(u32) -> Option<u32> {
    let now = conv.on_disk(ws, file);
    move |line| match &now {
        OnDisk::Moved(moved) => moved.lines.to_live(line),
        _ => Some(line),
    }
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
        return is_there.then(|| location(&open.file_path, (start.0, open.char_col_to_utf16_col(start.0, start.1)), (end.0, open.char_col_to_utf16_col(end.0, end.1))));
    }
    // Changed on disk since it was indexed: the lines it has now; a definition on a line changed since is not where the
    // index saw it.
    let on_disk = line_on_disk(ws, file, conv);
    let start = (on_disk(start.0).filter(|&l| l > 0)?, start.1);
    let end = on_disk(end.0).map_or(start, |l| (l, end.1));
    Some(location(file, (start.0, conv.char_col_to_utf16_col(file, start.0, start.1)), (end.0, conv.char_col_to_utf16_col(file, end.0, end.1))))
}

/// The place of the name of `def` on a line that was edited since the index was made: `size` of `pub size: u16`, which was `pub size: u8`.
pub(super) fn on_edited_line(ws: &WorkspaceIndex, def: &ResolvedDefinition<'_>, overlays: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
    let path = type_definition_parse::on_disk(def.resolved_path());
    let file = path.to_str()?;
    let moved = match overlays.get(file) {
        Some(open) => std::sync::Arc::new(Moved::new(open.compiled_text.clone()?, open.text.clone())),
        None => match conv.on_disk(ws, file) {
            OnDisk::Moved(moved) => moved,
            _ => return None,
        },
    };
    let line = def.start_line.checked_sub(1)?;
    let text = moved.indexed.lines().nth(line as usize)?;
    let (before, name) = text.split_at(text.char_indices().nth(def.start_col.checked_sub(1)? as usize)?.0);
    let is_it = raw_names::token_at(name, 0).is_some_and(|token| raw_names::is_token_of(&name[token], def.name.rsplit("::").next().unwrap_or(def.name)));
    let ((line, start), (end_line, end)) = moved.name_now((line, before.encode_utf16().count() as u32)).filter(|_| is_it)?;
    let file = overlays.get(file).map_or(file, |open| open.file_path.as_str());
    Some(location(file, (line + 1, start), (end_line + 1, end)))
}

/// `def` with the lines it has in its file as it is now: the open buffer, or the file on disk. For reading its declaration
/// and its docs there. Of an item that is there no more the line is 0.
pub(crate) fn as_of_now<'a>(ws: Option<&WorkspaceIndex>, def: &ResolvedDefinition<'a>, overlays: Option<&OverlayManager>) -> ResolvedDefinition<'a> {
    let path = type_definition_parse::on_disk(def.resolved_path());
    let file = path.to_str().unwrap_or(def.file);
    let lines = match overlays.and_then(|o| o.get(file)) {
        Some(open) if open.is_dirty() => open.line_map(),
        Some(_) => None,
        None => ws.and_then(|w| w.source_hash_for_file(file)).and_then(|h| crate::indexer::source_snapshots::disk_line_map(file, h)),
    };
    let now = |line: u32| lines.as_ref().map_or(line, |m| m.near_live(line));
    let mut start_line = now(def.start_line);
    if lines.as_ref().is_some_and(|lines| lines.to_live(def.start_line).is_none()) {
        let text = overlays.and_then(|o| o.get(file)).map(|open| open.text.clone()).or_else(|| std::fs::read_to_string(file).ok());
        let found = text.and_then(|text| declared::line_of(&text, def, start_line));
        start_line = found.unwrap_or(if declared::is_told(def.kind) { 0 } else { start_line });
    }
    ResolvedDefinition { start_line, end_line: now(def.end_line).max(start_line), ..def.clone() }
}

/// A place the live layer names: in the text that the file has now, open or on disk, or in the text the index compiled.
pub(super) fn of_live(ws: &WorkspaceIndex, loc: &LiveLocation, overlays: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
    let file = loc.file.to_str()?;
    let mut position = |line: u32, col: u32| -> Option<Position> {
        if let Some(open) = overlays.get(file) {
            let (line, col) = if !loc.live && open.is_dirty() { open.map_compiled_to_live(line, col)? } else { (line, col) };
            return Some((line, open.char_col_to_utf16_col(line, col)));
        }
        let line = if loc.live { line } else { line_on_disk(ws, file, conv)(line)? };
        Some((line, conv.char_col_to_utf16_col(file, line, col)))
    };
    let (start, end) = (position(loc.line, loc.col)?, position(loc.end_line, loc.end_col)?);
    Some(location(file, start, end))
}

/// The 0-based lines `(start, end)` of the indexed text of `file` in the text open in it now; `None` when one of them
/// was edited since. One line map for both.
pub(super) fn live_lines(ws: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter, file: &str, (start, end): (u32, u32)) -> Option<(u32, u32)> {
    let map = match overlay_mgr.get(file) {
        Some(ov) if ov.is_dirty() => ov.line_map()?,
        Some(_) => return Some((start, end)),
        None => match ws.map(|ws| conv.on_disk(ws, file)) {
            Some(OnDisk::Moved(moved)) => moved.lines.clone(),
            _ => return Some((start, end)),
        },
    };
    let at = |l: u32| map.to_live(l + 1).map(|l| l - 1);
    Some((at(start)?, if end == start { at(start)? } else { at(end)? }))
}

/// What `answer` finds in the index, at the places that it has now: one on a line that was edited since is dropped. The converter that
/// it is given reads the indexed texts, whose lines and columns the index has.
pub(super) fn from_index(
    ws: &WorkspaceIndex,
    overlay_mgr: &OverlayManager,
    conv: &mut PositionConverter,
    answer: impl Fn(&mut PositionConverter) -> Option<Value>,
) -> Option<Value> {
    // It reads each file that it answers a place in.
    let (mut found, files) = conv.reads(&answer);
    let mut indexed = |file: &str| match overlay_mgr.get(file) {
        Some(open) => open.compiled_text.clone().filter(|_| open.is_dirty()),
        None => match conv.on_disk(ws, file) {
            OnDisk::Moved(moved) => Some(moved.indexed.clone()),
            _ => None,
        },
    };
    let texts: Vec<(String, String)> = files.into_iter().filter_map(|file| indexed(&file).map(|text| (file, text))).collect();
    if !texts.is_empty() {
        found = answer(&mut PositionConverter::with_texts(texts.into_iter()));
    }
    Some(in_open_buffers(found?, Some(ws), overlay_mgr, conv)).filter(|found| !found.is_null())
}

/// `found`, locations given in the indexed text, with each one in a buffer edited since moved to the line it is on now,
/// and one on a line edited since dropped. A declaration below an unsaved comment line was answered on the line above
/// it, inside the comment (issue #42). Not for a location in the open text already (ocr review of d37480a9).
pub(super) fn in_open_buffers(found: Value, ws: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Value {
    let mut live = |loc: &Value| -> Option<Value> {
        let file = uri_to_path(loc["uri"].as_str()?);
        let line = |p: &Value| p["line"].as_u64().and_then(|l| u32::try_from(l).ok());
        let (start, end) = live_lines(ws, overlay_mgr, conv, &file, (line(&loc["range"]["start"])?, line(&loc["range"]["end"])?))?;
        let mut moved = loc.clone();
        moved["range"]["start"]["line"] = start.into();
        moved["range"]["end"]["line"] = end.into();
        Some(moved)
    };
    match &found {
        Value::Array(locs) => {
            let kept: Vec<Value> = locs.iter().filter_map(live).collect();
            match kept.len() {
                0 => Value::Null,
                _ => Value::Array(kept),
            }
        }
        Value::Object(_) if found.get("uri").is_some() => live(&found).unwrap_or(Value::Null),
        _ => found,
    }
}

fn is_ident_on_line(text: &str, line_starts: &[usize], line_1based: u32, name: &str) -> bool {
    let line_idx = line_1based.saturating_sub(1) as usize;
    let Some(&start) = line_starts.get(line_idx) else { return false };
    let end = line_starts.get(line_idx + 1).map_or(text.len(), |&e| e.min(text.len()));
    let Some(line) = text.get(start..end) else { return false };
    ridx_format::raw_names::places(line, name).next().is_some()
}

/// Whether `name` is still on the lines a definition was mapped to.
fn is_def_valid_in_overlay(target_ov: &DocumentOverlay, name: &str, start_line: u32, end_line: u32) -> bool {
    let last = std::cmp::min(start_line + 3, end_line.max(start_line));
    (start_line..=last).any(|line| is_ident_on_line(&target_ov.text, &target_ov.line_starts, line, name))
}
