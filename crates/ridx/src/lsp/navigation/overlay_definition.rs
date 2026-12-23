/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The definition of a name in code just typed, which the index has no reference for yet.

use super::unsaved_name::UnsavedName;
use super::*;
use ridx_format::raw_names::is_token_of;

pub(super) fn lookup(workspace: Option<&WorkspaceIndex>, overlays: &OverlayManager, conv: &mut PositionConverter, file: &str, line: u32, col: u32) -> Option<Value> {
    let doc = overlays.get(file)?;
    if let Some(found) = workspace.and_then(|ws| UnsavedName::at(ws, overlays, conv, file, line, col)?.location(ws, overlays, conv)) {
        return Some(found);
    }
    let (written, start, _) = doc.get_ident_and_span_at(line, col)?;
    let offset = doc.line_starts.get(line.checked_sub(1)? as usize)? + start;
    let before = doc.text.get(..offset)?.trim_end();
    if before.ends_with('.') && !before.ends_with("..") {
        // Do not pick an unrelated global of the same name for a member.
        let ws = workspace.filter(|_| doc.is_dirty())?;
        if doc.is_opaque(offset) {
            return None;
        }
        let db = live_db_for(ws);
        let completion = db.lock().unwrap_or_else(|e| e.into_inner()).dot_completion(ws, file, offset as u32, Some(overlays));
        let loc = completion.cands.into_iter().find(|c| is_token_of(&written, &c.label) && c.kind == DefKind::Field)?.def_location?;
        return place::of_live(ws, &loc, overlays, conv);
    }
    let prefix = doc.get_path_prefix_at(line, col);
    if prefix.is_none() && before.ends_with("::") {
        // `::name` is a crate, `<T>::name` a member of a type: neither is an item of this file.
        return None;
    }
    let def = overlays.find_global_symbol_definition(file, &doc.index_form(&written, offset), prefix.as_deref())?;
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
