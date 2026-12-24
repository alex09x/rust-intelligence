/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Build insertions from the updated buffer signatures, including parameter snippets.
use super::completion::{completion_list, CompletionList};
use super::completion_macro::without_edits;
use crate::lsp::{
    error::LspResult,
    live_move::Moves,
    protocol::{uri_to_path, PositionConverter},
};
use crate::overlay::OverlayManager;
use ridx_format::WorkspaceIndex;
use serde_json::Value;

/// The completion list at the cursor, each item carrying the edit accepting it makes (see [`completion_edits`]).
///
/// [`completion_edits`]: super::completion_edits
pub fn handle_completion(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> LspResult<Value> {
    with_live_members(msg, workspace, overlay_mgr, conv, None)
}

pub(crate) fn with_live_members(
    msg: &Value,
    workspace: Option<&WorkspaceIndex>,
    overlay_mgr: &OverlayManager,
    conv: &mut PositionConverter,
    moves: Option<&Moves>,
) -> LspResult<Value> {
    let CompletionList { mut response, is_by_type } = completion_list(msg, workspace, overlay_mgr, conv)?;
    let (uri, line_0based, utf16_col_0based) = crate::lsp::params::text_document_position(msg)?;
    let file = uri_to_path(uri);
    let scopes;
    let text: &str = if let Some(overlay) = overlay_mgr.get(&file) {
        &overlay.text
    } else if let Some(s) = super::scope_cache::get_or_parse_file_scopes(&file, None) {
        scopes = s;
        &scopes.text
    } else {
        return Ok(without_edits(response));
    };
    let Some(line_start) = line_start_byte(text, line_0based as usize) else { return Ok(without_edits(response)) };
    let line_end = text[line_start..].find('\n').map_or(text.len(), |i| line_start + i);
    let line = &text[line_start..line_end];
    let cursor = utf16_to_byte(line, utf16_col_0based);
    if !is_by_type {
        super::self_members::add_buffer_members(&mut response, text, line_0based, &line[..cursor]);
    }
    if let Some(moves) = moves {
        moves.supplement(msg, &mut response);
    }
    let above = crate::lsp::editing::action_parse::mask_comments_and_strings(&text[..line_start + cursor]);
    let site = super::completion_edits::EditSite {
        before: &line[..cursor],
        after: &line[cursor..],
        line_0based,
        line_start,
        col_utf16: utf16_col_0based,
        in_use_item: super::completion_use::in_use_item(&above, above.len()),
        above: &above,
        doc_text: text,
        file: std::path::Path::new(&file),
    };
    super::completion_edits::apply(&mut response, &site);
    Ok(response)
}

fn line_start_byte(text: &str, line: usize) -> Option<usize> {
    if line == 0 {
        return Some(0);
    }
    text.match_indices('\n').nth(line - 1).map(|(i, _)| i + 1)
}

/// The byte offset in `line` of the UTF-16 column `col`, clamped to the line.
fn utf16_to_byte(line: &str, col: u32) -> usize {
    let mut units = 0u32;
    for (i, c) in line.char_indices() {
        if units >= col {
            return i;
        }
        units += c.len_utf16() as u32;
    }
    line.len()
}
