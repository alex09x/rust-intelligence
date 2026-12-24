/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The types that the index has, as they are after the edits it does not have: an edit can change the type of a variable whose own
//! line stays as it was.

use crate::live::{LineIndex, LiveTy, OldCode, TypeNow};
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{is_source_of, WorkspaceIndex};
use std::borrow::Cow;
use std::path::Path;

/// From where to where, in lines and columns of characters from 1.
pub(super) type Span = ((u32, u32), (u32, u32));

/// What the types at `spans` of `file` are now that the index has. A name has an empty span, where it starts.
pub(super) fn types_now(ws: &WorkspaceIndex, overlays: &OverlayManager, file: &str, spans: &[Span]) -> Vec<TypeNow> {
    let mut found = vec![TypeNow::AsIndexed; spans.len()];
    let is_edited = |path: &String| overlays.get(path).is_some_and(|document| document.is_dirty());
    if spans.is_empty() || !overlays.open_file_paths().iter().any(is_edited) {
        return found;
    }
    let document = overlays.get(file);
    let Some(now) = document.map(|document| Cow::Borrowed(document.text.as_str())).or_else(|| unchanged_on_disk(ws, file).map(Cow::Owned)) else { return found };
    let indexed = document.and_then(|document| document.compiled_text.as_deref()).unwrap_or(&now);
    let map = document.filter(|document| document.is_dirty()).map(|document| document.line_map());
    let (lines, indexed_lines) = (LineIndex::new(&now), LineIndex::new(indexed));
    let before = |(line, col): (u32, u32)| {
        let line = map.as_ref().map_or(Some(line), |map| map.as_ref()?.to_baseline(line))?;
        indexed_lines.to_byte(indexed, line, col)
    };
    let code = |&(start, end): &Span| {
        let at = |(line, col)| lines.to_byte(&now, line, col);
        Some(OldCode { now: at(start)?..at(end)?, indexed: before(start)?..before(end)? })
    };
    let (asked, codes): (Vec<usize>, Vec<OldCode>) = spans.iter().enumerate().filter_map(|(at, span)| Some((at, code(span)?))).unzip();
    let db = crate::lsp::navigation::live_db_for(ws);
    let types = db.lock().unwrap_or_else(|e| e.into_inner()).types_now(ws, Path::new(file), &codes, Some(overlays));
    for (at, ty) in asked.into_iter().zip(types) {
        found[at] = ty;
    }
    found
}

/// The type at the name that starts at `at` of `file`, when an edit has changed the one that the index has: `None` in it when nothing
/// tells the type any more.
pub(super) fn changed_type(ws: &WorkspaceIndex, overlays: &OverlayManager, file: &str, at: (u32, u32)) -> Option<Option<LiveTy>> {
    match types_now(ws, overlays, file, &[(at, at)]).pop()? {
        TypeNow::AsIndexed => None,
        TypeNow::Changed(ty) => Some(Some(ty)),
        TypeNow::Unknown => Some(None),
    }
}

/// Whether the item around the name at `line`, `col` of an open document was edited since it was indexed.
pub(super) fn is_item_edited(document: &DocumentOverlay, line: u32, col: u32) -> bool {
    let Some(map) = document.line_map().filter(|_| document.is_dirty()) else { return false };
    let tree = ridx_syntax::parse(&document.text);
    let at = tree.covering(document.line_char_col_to_byte(line, col));
    let Some(item) = std::iter::once(at).chain(tree.ancestors(at)).find(|&node| tree.kind(node).is_item()) else { return false };
    let line_of = |byte: usize| document.byte_to_char_line_col(byte).0;
    let lines = line_of(tree.range(item).start)..=line_of(tree.range(item).end.saturating_sub(1));
    let before: Option<Vec<u32>> = lines.map(|line| map.to_baseline(line)).collect();
    // Lines that were next to each other are so still.
    before.is_none_or(|before| before.windows(2).any(|pair| pair[1] != pair[0] + 1))
}

/// The text of a file that is not open, when it is the one that was indexed.
fn unchanged_on_disk(ws: &WorkspaceIndex, file: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    is_source_of(ws.source_hash_for_file(file)?, text.as_bytes()).then_some(text)
}
