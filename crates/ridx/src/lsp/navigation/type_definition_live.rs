/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `textDocument/typeDefinition` from the type inferred at the cursor: every type the inferred type names
//! (`Vec<Foo>` leads to `Vec`, `Foo` and the allocator), on saved and on edited buffers alike, backed by one
//! [`LiveDb`] per workspace.

use std::sync::{Arc, Mutex, OnceLock};

use super::type_definition_lookup::format_location;
use super::type_definition_walk::finalize_locations;
use crate::live::LiveDb;
use crate::lsp::protocol::PositionConverter;
use crate::overlay::OverlayManager;
use ridx_format::WorkspaceIndex;
use serde_json::Value;

/// The [`LiveDb`] of a workspace. Who tells it what the next questions are about holds it until then.
pub(crate) type SharedLiveDb = Arc<Mutex<LiveDb>>;
/// The [`LiveDb`]s of the workspaces served lately, most recent last, each under its workspace's instance id.
type LiveDbs = Vec<(u64, SharedLiveDb)>;
static LIVE_DBS: OnceLock<Mutex<LiveDbs>> = OnceLock::new();
/// How many workspaces keep their [`LiveDb`]: a multi-root server's roots, without one evicting the other's on
/// every request it alternates between them. The tests of one process run a server each.
const LIVE_DB_SLOTS: usize = if cfg!(test) { 32 } else { 4 };

/// The [`LiveDb`] of `ws` every handler shares, so a file is parsed and a function inferred once. One
/// database serves one workspace; requests alternating between workspaces keep each one's database instead of
/// rebuilding a single shared one each time.
pub(crate) fn live_db_for(ws: &WorkspaceIndex) -> SharedLiveDb {
    live_db_of(&mut LIVE_DBS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()), ws.instance_id())
}

/// The one of the workspace `id`. A new one takes the place of the oldest that nobody holds.
fn live_db_of(dbs: &mut LiveDbs, id: u64) -> SharedLiveDb {
    let known = dbs.iter().position(|(i, _)| *i == id).map(|pos| dbs.remove(pos));
    if known.is_none() && dbs.len() >= LIVE_DB_SLOTS {
        dbs.iter().position(|(_, db)| Arc::strong_count(db) == 1).map(|pos| dbs.remove(pos));
    }
    let (_, db) = known.unwrap_or_else(|| (id, Arc::new(Mutex::new(LiveDb::new()))));
    dbs.push((id, Arc::clone(&db)));
    db
}

/// Drops all derived snapshots, shard tables, and inference caches in every workspace's [`LiveDb`], and the
/// reference tables derived from the index. A database a panicking request left poisoned is reset too: its
/// half-updated state is what must not be served again.
pub(crate) fn clear_live_db_cache() {
    super::type_definition_lookup::clear_ws_type_index();
    if let Some(dbs) = LIVE_DBS.get() {
        for (_, lock) in dbs.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            lock.lock().unwrap_or_else(|e| e.into_inner()).clear();
            lock.clear_poison();
        }
    }
}

/// The byte offset of the 1-based `line` and character column `col` in `text`.
pub(crate) fn byte_offset_at(text: &str, line: u32, col: u32) -> Option<u32> {
    let mut start = 0usize;
    for _ in 1..line {
        start += text[start..].find('\n')? + 1;
    }
    let line_text = text[start..].split('\n').next().unwrap_or("");
    let in_line = line_text.char_indices().nth(col.saturating_sub(1) as usize).map_or(line_text.len(), |(i, _)| i);
    u32::try_from(start + in_line).ok()
}

/// The byte offset of the 1-based `line` and character column `col` of `file`, from its open buffer or from disk.
pub(crate) fn byte_offset_from_conv_or_overlay(file: &str, line: u32, col: u32, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Option<u32> {
    if let Some(overlay) = overlay_mgr.get(file) {
        return byte_offset_at(&overlay.text, line, col);
    }
    let line_text = conv.get_line(file, line)?;
    if crate::live::query::is_top_level_use_line(line_text) {
        return None;
    }
    let in_line = line_text.char_indices().nth(col.saturating_sub(1) as usize).map_or(line_text.len(), |(i, _)| i);
    let (_, starts) = &**conv.cache.get(file)?;
    let start = *starts.get(line.saturating_sub(1) as usize)?;
    u32::try_from(start + in_line).ok()
}

#[allow(clippy::too_many_arguments)]
fn resolve_type_slow(
    ws: &WorkspaceIndex,
    file: &str,
    p: &std::path::Path,
    line: u32,
    utf16_col: u32,
    col_out: &mut Option<u32>,
    overlay_mgr: &OverlayManager,
    conv: &mut PositionConverter,
) -> (Option<crate::live::LiveTy>, Option<Vec<(usize, u32)>>) {
    let col = *col_out.get_or_insert_with(|| conv.utf16_col_to_char_col(file, line, utf16_col));
    let Some(offset) = byte_offset_from_conv_or_overlay(file, line, col, overlay_mgr, conv) else {
        let units = live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).units_for_file(ws, p);
        return (None, units);
    };
    let clean_hint = conv.cache.get(file).map(|known| known.0.as_str());
    let db = live_db_for(ws);
    let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
    (db.type_at_with_hint(ws, p, offset, Some(overlay_mgr), clean_hint), db.units_for_file(ws, p))
}

/// Formatted definition locations with completeness flag, plus candidate units on fallback.
pub(super) type ResolvedInferredType = (Option<(Value, bool)>, Option<Vec<(usize, u32)>>);

/// The definitions of the types in the type inferred at the cursor (plus whether inference was complete without `{unknown}`), or `None`.
pub(super) fn resolve_inferred_type(
    ws: &WorkspaceIndex,
    file: &str,
    line: u32,
    utf16_col: u32,
    (col_out, line_out): (&mut Option<u32>, &mut Option<String>),
    overlay_mgr: &OverlayManager,
    conv: &mut PositionConverter,
) -> ResolvedInferredType {
    let p = std::path::Path::new(file);
    let is_dirty = overlay_mgr.get(file).is_some_and(|o| o.is_dirty());
    let (ty_opt, units) = if col_out.is_none() && overlay_mgr.open_count() == 0 {
        let (ty, u, col_line_fast) = {
            let db = live_db_for(ws);
            let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
            db.resolve_pos_and_type_at(ws, p, line, utf16_col, Some(overlay_mgr))
        };
        if let Some((c, l_str)) = col_line_fast {
            *col_out = Some(c);
            *line_out = Some(l_str);
            (ty, u)
        } else {
            resolve_type_slow(ws, file, p, line, utf16_col, col_out, overlay_mgr, conv)
        }
    } else {
        resolve_type_slow(ws, file, p, line, utf16_col, col_out, overlay_mgr, conv)
    };
    let Some(ty) = ty_opt else { return (None, units) };
    if ty.defs.is_empty() {
        return (None, units);
    }
    let complete = is_dirty || !ty.display.contains("{unknown}");
    // A definition from the index is in its indexed text: moved to its line in an edited buffer, or dropped when that
    // line was edited; one of an edited buffer is where it is now (ocr review of d37480a9).
    let locs = ty
        .defs
        .iter()
        .filter_map(|d| {
            let (line, end_line) = if d.live {
                (d.line, d.end_line)
            } else {
                let (s, e) = super::place::live_lines(Some(ws), overlay_mgr, conv, &d.file.to_string_lossy(), (d.line.saturating_sub(1), d.end_line.saturating_sub(1)))?;
                (s + 1, e + 1)
            };
            Some(format_location(&d.file, &d.file.to_string_lossy(), (line, d.col, end_line, d.end_col), conv))
        })
        .collect();
    (finalize_locations(locs).map(|v| (v, complete)), units)
}

#[cfg(test)]
mod tests {
    use super::{byte_offset_at, live_db_of, LIVE_DB_SLOTS};
    use std::sync::Arc;

    #[test]
    fn a_database_that_is_held_stays() {
        let mut dbs = Vec::new();
        let held = live_db_of(&mut dbs, 0);
        (1..100).for_each(|id| drop(live_db_of(&mut dbs, id)));
        assert_eq!(dbs.len(), LIVE_DB_SLOTS);
        assert!(Arc::ptr_eq(&held, &live_db_of(&mut dbs, 0)));
    }

    #[test]
    fn test_byte_offset_at_counts_characters_not_bytes() {
        let text = "let a = 1;\nlet é = b;\n";
        assert_eq!(byte_offset_at(text, 1, 1), Some(0));
        assert_eq!(byte_offset_at(text, 2, 5), Some(15));
        // `é` is two bytes: the column after it is one character, two bytes further.
        assert_eq!(byte_offset_at(text, 2, 6), Some(17));
        assert_eq!(byte_offset_at(text, 2, 99), Some(22));
        assert_eq!(byte_offset_at(text, 9, 1), None);
    }
}
