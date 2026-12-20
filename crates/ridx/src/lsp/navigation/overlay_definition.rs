/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A newly typed field has no reference span in the compiled index yet.
use super::*;

pub(super) fn lookup(workspace: Option<&WorkspaceIndex>, overlays: &OverlayManager, conv: &mut PositionConverter, file: &str, line: u32, col: u32) -> Option<Value> {
    let doc = overlays.get(file)?;
    let (name, start, _) = doc.get_ident_and_span_at(line, col)?;
    let offset = doc.line_starts.get(line.checked_sub(1)? as usize)? + start;
    let before = doc.text.get(..offset)?.trim_end();
    if before.ends_with('.') && !before.ends_with("..") {
        // Do not pick an unrelated global of the same name for a member.
        let ws = workspace.filter(|_| doc.is_dirty())?;
        if doc.opaque.iter().any(|&(a, b)| a <= offset && offset < b) {
            return None;
        }
        let db = live_db_for(ws);
        let completion = db.lock().unwrap_or_else(|e| e.into_inner()).dot_completion(ws, file, offset as u32, Some(overlays));
        let loc = completion.cands.into_iter().find(|c| c.label == name && c.kind == DefKind::Field)?.def_location?;
        let target = loc.file.to_str()?;
        let position = |l: u32, c: u32, conv: &mut PositionConverter| -> Option<Value> {
            let (l, col) = if let Some(open) = overlays.get(target) {
                let (l, c) = if !loc.live && open.is_dirty() { open.map_compiled_to_live(l, c)? } else { (l, c) };
                (l, open.char_col_to_utf16_col(l, c))
            } else {
                let line = ws.source_hash_for_file(target).and_then(|h| crate::indexer::source_snapshots::disk_line_map(target, h)).map_or(Some(l), |m| m.to_live(l))?;
                (line, conv.char_col_to_utf16_col(target, line, c))
            };
            Some(json!({"line":l.saturating_sub(1),"character":col}))
        };
        return Some(json!({"uri":path_to_uri(target),"range":{"start":position(loc.line,loc.col,conv)?,"end":position(loc.end_line,loc.end_col,conv)?}}));
    }
    let prefix = doc.get_path_prefix_at(line, col);
    let def = overlays.find_global_symbol_definition(file, &name, prefix.as_deref())?;
    let open = overlays.get(&def.file);
    if def.file != file && workspace.is_some() && !doc.is_dirty() && !open.is_some_and(|o| o.is_dirty()) {
        return None;
    }
    let mut position = |l: u32, c: u32| {
        let col = if let Some(o) = open { o.char_col_to_utf16_col(l, c) } else { conv.char_col_to_utf16_col(&def.file, l, c) };
        json!({"line":l.saturating_sub(1),"character":col})
    };
    Some(json!({"uri":path_to_uri(&def.file),"range":{"start":position(def.start_line,def.start_col),"end":position(def.end_line,def.end_col)}}))
}
