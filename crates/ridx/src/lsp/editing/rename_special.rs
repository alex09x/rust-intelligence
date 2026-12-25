/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a rename has to know of the word under the cursor: whether it is a keyword, and the type that `Self` stands for.

use crate::lsp::error::{LspError, LspResult};
use crate::overlay::mapping::is_byte_in_string_or_comment;
use crate::overlay::OverlayManager;
use ridx_format::raw_names::{columns, token_at};
use ridx_format::{DefKind, WorkspaceIndex};

fn char_col_to_byte(line: &str, col_1based: u32) -> usize {
    let target = col_1based.saturating_sub(1) as usize;
    line.char_indices().nth(target).map(|(b, _)| b).unwrap_or(line.len())
}

/// `text` with the byte of a place in it, if there is a quote in the line, as where a lifetime is.
pub(super) fn quoted_place(text: Option<&str>, line_1based: u32, col_1based: u32) -> Option<(&str, usize)> {
    let (text, number) = (text?, line_1based.checked_sub(1)? as usize);
    let line = text.lines().nth(number).filter(|line| line.contains('\''))?;
    let start: usize = text.split_inclusive('\n').take(number).map(str::len).sum();
    Some((text, start + char_col_to_byte(line, col_1based)))
}

/// The identifier the 1-based character column `col_1based` is in and the column it starts at, a raw one with its `r#`.
pub(super) fn extract_full_ident_around_col(line: &str, col_1based: u32) -> Option<(u32, &str)> {
    let at = char_col_to_byte(line, col_1based);
    if at >= line.len() || is_byte_in_string_or_comment(line, at) {
        return None;
    }
    word_around_col(line, col_1based)
}

/// The name at a column of `line`, also in a string or a comment, with the column that it starts at.
pub(super) fn word_around_col(line: &str, col_1based: u32) -> Option<(u32, &str)> {
    let at = char_col_to_byte(line, col_1based);
    let token = token_at(line, at).filter(|token| at < token.end)?;
    Some((columns(line, &token).0, &line[token]))
}

fn load_source_text<'a>(file: &str, overlay_mgr: &'a OverlayManager, preloaded: Option<&'a str>, scratch: &'a mut Option<String>) -> Option<&'a str> {
    if let Some(o) = overlay_mgr.get(file) {
        return Some(o.text.as_str());
    }
    if let Some(s) = preloaded {
        return Some(s);
    }
    *scratch = std::fs::read_to_string(file).ok();
    scratch.as_deref()
}

pub fn check_cursor_not_keyword(file: &str, line_1based: u32, col_1based: u32, overlay_mgr: &OverlayManager, preloaded: Option<&str>, err_msg: &str) -> LspResult<()> {
    let mut scratch = None;
    let Some(text) = load_source_text(file, overlay_mgr, preloaded, &mut scratch) else {
        return Ok(());
    };
    let Some(line) = text.lines().nth(line_1based.saturating_sub(1) as usize) else { return Ok(()) };
    let b_pos = char_col_to_byte(line, col_1based);
    // A string can have quotes in it, or go over several lines.
    let is_opaque = overlay_mgr.get(file).is_some_and(|open| open.is_opaque(open.line_char_col_to_byte(line_1based, col_1based)));
    if b_pos >= line.len() || is_opaque || is_byte_in_string_or_comment(line, b_pos) {
        return Ok(());
    }
    let bytes = line.as_bytes();
    let is_ascii_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    if !is_ascii_id(bytes[b_pos]) {
        return Ok(());
    }
    let mut s = b_pos;
    while s > 0 && is_ascii_id(bytes[s - 1]) {
        s -= 1;
    }
    let mut e = b_pos;
    while e < bytes.len() && is_ascii_id(bytes[e]) {
        e += 1;
    }
    if line.get(s.saturating_sub(2)..s) == Some("r#") || (s > 0 && bytes[s - 1] == b'\'') {
        return Ok(());
    }
    let tok = &line[s..e];
    if tok == "_" || (tok != "Self" && super::ident::is_keyword_of_file(tok, file)) {
        return Err(LspError::request_failed(err_msg));
    }
    Ok(())
}

pub fn resolve_self_keyword_target(
    ws: &WorkspaceIndex,
    file: &str,
    line_1based: u32,
    col_1based: u32,
    overlay_mgr: &OverlayManager,
    preloaded: Option<&str>,
) -> Option<LspResult<(String, u32, u32)>> {
    let mut scratch = None;
    let text = load_source_text(file, overlay_mgr, preloaded, &mut scratch)?;
    let lines: Vec<&str> = text.lines().collect();
    let cur_idx = line_1based.saturating_sub(1) as usize;
    let cur_line = *lines.get(cur_idx)?;
    if extract_full_ident_around_col(cur_line, col_1based).map(|(_, s)| s) != Some("Self") {
        return None;
    }
    let mut depth = 0i32;
    let mut type_name: Option<String> = None;
    for idx in (0..=cur_idx).rev() {
        let code = lines[idx].split("//").next().unwrap_or(lines[idx]);
        if idx < cur_idx {
            for b in code.bytes().rev() {
                if b == b'}' {
                    depth += 1;
                } else if b == b'{' {
                    depth -= 1;
                }
            }
        }
        if depth <= 0 {
            let trimmed = code.trim_start();
            if trimmed.starts_with("trait ") || trimmed.starts_with("pub trait ") || trimmed.starts_with("pub(crate) trait ") {
                return Some(Err(LspError::request_failed("Cannot rename 'Self' inside a trait definition")));
            }
            let rest = trimmed.strip_prefix("unsafe ").map(str::trim_start).unwrap_or(trimmed);
            if let Some(after_impl) = rest.strip_prefix("impl") {
                if after_impl.starts_with(|c: char| c.is_whitespace() || c == '<') {
                    let before_brace = after_impl.split('{').next().unwrap_or(after_impl).split(" where ").next().unwrap_or(after_impl);
                    let rhs = before_brace.rsplit_once(" for ").map(|(_, r)| r).unwrap_or(before_brace).trim();
                    let stripped = if rhs.starts_with('<') { rhs.split_once('>').map(|(_, r)| r.trim()).unwrap_or(rhs) } else { rhs };
                    let clean = stripped.trim_start_matches('&').trim_start_matches("mut ").split(['<', ' ', '{', '(']).next().unwrap_or("").rsplit("::").next().unwrap_or("");
                    if !clean.is_empty() {
                        type_name = Some(clean.to_string());
                        break;
                    }
                }
            }
            for kw in ["struct ", "enum ", "union "] {
                if let Some((_, after_kw)) = rest.split_once(kw) {
                    let clean = after_kw.trim().split(['<', ' ', '{', '(', ';']).next().unwrap_or("");
                    if !clean.is_empty() {
                        type_name = Some(clean.to_string());
                        break;
                    }
                }
            }
            if type_name.is_some() {
                break;
            }
        }
    }
    let t_name = type_name?;
    for (idx, &ln) in lines.iter().enumerate() {
        let code = ln.split("//").next().unwrap_or(ln);
        for (kw, kind) in [("struct", DefKind::Struct), ("enum", DefKind::Enum), ("union", DefKind::Union)] {
            if code.contains(kw) && code.contains(&t_name) {
                if let Some(col) = super::ident::find_declaration_ident_col(code, &t_name, kind) {
                    return Some(Ok((file.to_string(), (idx + 1) as u32, col)));
                }
            }
        }
    }
    if let Some(sym) = ws.find_first_symbol(&t_name, |s| s.name == t_name && matches!(s.kind, DefKind::Struct | DefKind::Enum | DefKind::Union)) {
        if let Some(p) = sym.resolved_path().to_str() {
            return Some(Ok((p.to_string(), sym.span.start_line(), sym.span.start_col())));
        }
    }
    None
}
