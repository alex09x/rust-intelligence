/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Symbol resolution, definition lookup, and identifier inspection for document overlays.

use super::mapping::{strip_leading_whitespace_and_comments, strip_trailing_whitespace_and_comments};
use super::parser::{is_rust_ident_continue, is_rust_ident_start};
use super::{DocumentOverlay, OverlayDefinition, OverlaySymbol};
use ridx_format::DefKind;

/// The identifier `line[start..end]` widened to its raw form (`r#type`), whether `start..end` covers the `r` or the
/// name after `#`; any other identifier as it is.
fn widen_raw_ident(line: &str, start: usize, end: usize) -> (usize, usize) {
    let name_follows = |at: usize| line[at..].starts_with('#') && line[at + 1..].chars().next().is_some_and(is_rust_ident_start);
    if &line[start..end] == "r" && name_follows(end) {
        let after = end + 1;
        let len = line[after..].find(|c: char| !is_rust_ident_continue(c)).unwrap_or(line.len() - after);
        return (start, after + len);
    }
    let raw_prefix = line[..start].ends_with("r#") && !line[..start - 2].chars().next_back().is_some_and(is_rust_ident_continue);
    if raw_prefix {
        (start - 2, end)
    } else {
        (start, end)
    }
}

impl DocumentOverlay {
    /// Finds a symbol definition at a cursor location within the active buffer.
    pub fn find_definition_at(&self, line: u32, col: u32) -> Option<OverlayDefinition> {
        // 1. Direct hit on an existing overlay definition span
        for sym in &self.symbols {
            if line < sym.start_line || line > sym.end_line {
                continue;
            }
            if line == sym.start_line && col < sym.start_col {
                continue;
            }
            if line == sym.end_line && col > sym.end_col {
                continue;
            }
            // `Ok(v) | Err(v)` binds one `v`: each branch's name resolves to the first.
            let sym = if sym.kind == DefKind::Local {
                self.symbols
                    .iter()
                    .find(|o| o.kind == DefKind::Local && o.name == sym.name && o.scope_id == sym.scope_id && o.scope_start_byte == sym.scope_start_byte)
                    .unwrap_or(sym)
            } else {
                sym
            };
            return Some(OverlayDefinition {
                name: sym.name.clone(),
                kind: sym.kind,
                signature: sym.signature.clone(),
                file: self.file_path.clone(),
                start_line: sym.start_line,
                start_col: sym.start_col,
                end_line: sym.end_line,
                end_col: sym.end_col,
            });
        }

        // 2. Identifier at cursor location -> resolve to visible binding in lexical scope
        let (ident, start_b, end_b) = self.get_ident_and_span_at(line, col)?;
        let byte_pos = self.line_char_col_to_byte(line, col);

        let line_start = self.line_starts[line.saturating_sub(1) as usize];
        let ident_start = line_start + start_b;
        let ident_end = line_start + end_b;

        // If the token is part of a qualified path (e.g. `foo::bar` or `foo.bar` or `bar::baz`),
        // across newlines or comments, the single-file lexical overlay lacks path/type semantics:
        // abstain (return None) so the compiled index can resolve it accurately.
        let prefix = strip_trailing_whitespace_and_comments(&self.text[..ident_start]);
        if prefix.ends_with("::") || prefix.ends_with('.') {
            return None;
        }
        let suffix = strip_leading_whitespace_and_comments(&self.text[ident_end..]);
        if suffix.starts_with("::") {
            return None;
        }

        // Find innermost enclosing scope
        let mut best_scope = 0;
        let mut min_scope_len = usize::MAX;
        for s in &self.scopes {
            if byte_pos >= s.start_byte && byte_pos <= s.end_byte {
                let scope_len = s.end_byte.saturating_sub(s.start_byte);
                if scope_len < min_scope_len {
                    min_scope_len = scope_len;
                    best_scope = s.id;
                }
            }
        }

        // Walk up scope chain to find nearest visible matching symbol
        let mut cur = Some(best_scope);
        while let Some(sid) = cur {
            let mut best_match: Option<&OverlaySymbol> = None;
            for sym in &self.symbols {
                if sym.scope_id == sid && sym.name == ident {
                    let is_visible = match sym.kind {
                        DefKind::Fn | DefKind::Struct | DefKind::Enum | DefKind::Trait | DefKind::TyAlias | DefKind::Const | DefKind::Mod => true,
                        _ => sym.scope_start_byte <= byte_pos,
                    };
                    if is_visible {
                        if let Some(prev) = best_match {
                            if sym.scope_start_byte > prev.scope_start_byte {
                                best_match = Some(sym);
                            }
                        } else {
                            best_match = Some(sym);
                        }
                    }
                }
            }
            if let Some(sym) = best_match {
                return Some(OverlayDefinition {
                    name: sym.name.clone(),
                    kind: sym.kind,
                    signature: sym.signature.clone(),
                    file: self.file_path.clone(),
                    start_line: sym.start_line,
                    start_col: sym.start_col,
                    end_line: sym.end_line,
                    end_col: sym.end_col,
                });
            }
            cur = self.scopes.get(sid).and_then(|s| s.parent);
        }

        None
    }

    /// Returns the identifier at a given 1-based (line, char_col) in the buffer.
    #[allow(dead_code)]
    pub fn get_ident_at(&self, line: u32, col: u32) -> Option<String> {
        self.get_ident_and_span_at(line, col).map(|(s, _, _)| s)
    }

    /// Returns the module path prefix before an identifier (e.g. "foo::bar" before "baz").
    pub fn get_path_prefix_at(&self, line: u32, col: u32) -> Option<String> {
        let (_, start_b, _) = self.get_ident_and_span_at(line, col)?;
        let line_idx = line.saturating_sub(1) as usize;
        let line_start = *self.line_starts.get(line_idx)?;
        let ident_start = line_start + start_b;
        let prefix = strip_trailing_whitespace_and_comments(&self.text[..ident_start]);
        if let Some(raw_path) = prefix.strip_suffix("::") {
            let path_part = raw_path.trim_end();
            let mut start_pos = path_part.len();
            let bytes = path_part.as_bytes();
            while start_pos > 0 {
                let b = bytes[start_pos - 1];
                if start_pos >= 2 && &bytes[start_pos - 2..start_pos] == b"::" {
                    start_pos -= 2;
                } else if b == b'_' || b.is_ascii_alphanumeric() {
                    start_pos -= 1;
                } else {
                    break;
                }
            }
            let res = &path_part[start_pos..];
            if !res.is_empty() {
                return Some(res.to_string());
            }
        }
        None
    }

    /// Returns the identifier and its byte start and end offset within the line.
    pub fn get_ident_and_span_at(&self, line: u32, col: u32) -> Option<(String, usize, usize)> {
        let byte_pos = self.line_char_col_to_byte(line, col);
        let line_idx = line.saturating_sub(1) as usize;
        if line_idx >= self.line_starts.len() {
            return None;
        }
        let line_start = self.line_starts[line_idx];
        let line_end = if line_idx + 1 < self.line_starts.len() { self.line_starts[line_idx + 1] } else { self.text.len() };
        let line_text = &self.text[line_start..line_end];
        let col_byte = byte_pos.saturating_sub(line_start).min(line_text.len());

        let char_indices: Vec<(usize, char)> = line_text.char_indices().collect();
        if char_indices.is_empty() {
            return None;
        }

        let mut target_idx = None;
        for (i, &(idx, c)) in char_indices.iter().enumerate() {
            if idx <= col_byte && col_byte < idx + c.len_utf8() {
                target_idx = Some(i);
                break;
            }
        }
        if target_idx.is_none() && col_byte >= line_text.len() {
            target_idx = Some(char_indices.len().saturating_sub(1));
        }

        let idx = target_idx?;
        let c = char_indices[idx].1;
        if !is_rust_ident_continue(c) {
            if idx > 0 && is_rust_ident_continue(char_indices[idx - 1].1) {
                let mut start_i = idx - 1;
                while start_i > 0 && is_rust_ident_continue(char_indices[start_i - 1].1) {
                    start_i -= 1;
                }
                if is_rust_ident_start(char_indices[start_i].1) {
                    let (start_b, end_b) = widen_raw_ident(line_text, char_indices[start_i].0, char_indices[idx].0);
                    return Some((line_text[start_b..end_b].to_string(), start_b, end_b));
                }
            }
            return None;
        }

        let mut start_i = idx;
        while start_i > 0 && is_rust_ident_continue(char_indices[start_i - 1].1) {
            start_i -= 1;
        }
        let mut end_i = idx + 1;
        while end_i < char_indices.len() && is_rust_ident_continue(char_indices[end_i].1) {
            end_i += 1;
        }

        if is_rust_ident_start(char_indices[start_i].1) {
            let start_b = char_indices[start_i].0;
            let end_b = if end_i < char_indices.len() { char_indices[end_i].0 } else { line_text.len() };
            let (start_b, end_b) = widen_raw_ident(line_text, start_b, end_b);
            Some((line_text[start_b..end_b].to_string(), start_b, end_b))
        } else {
            None
        }
    }

    /// Returns all top-level and item symbols for LSP documentSymbol.
    pub fn document_symbols(&self) -> &[OverlaySymbol] {
        &self.symbols
    }

    /// Finds all references (including declaration) that resolve to the same local definition as (line, col).
    pub fn find_local_binding_references(&self, line: u32, col: u32) -> Vec<(u32, u32, u32, u32)> {
        let Some(target_def) = self.find_definition_at(line, col) else {
            return Vec::new();
        };

        // Only local bindings (let bindings, parameters) are handled by local fast path
        if target_def.kind != ridx_format::DefKind::Local {
            return Vec::new();
        }

        let mut results = Vec::new();
        let target_name = &target_def.name;

        // Iterate through all real code identifier tokens across the document
        for (line_1based, char_col) in find_document_matching_identifiers(&self.text, target_name) {
            if let Some(resolved) = self.find_definition_at(line_1based, char_col) {
                if resolved.start_line == target_def.start_line && resolved.start_col == target_def.start_col && resolved.file == target_def.file {
                    let end_col = char_col + target_name.chars().count() as u32;
                    let span = (line_1based, char_col, line_1based, end_col);
                    if !results.contains(&span) {
                        results.push(span);
                    }
                }
            }
        }
        results
    }
}

pub use super::scan::find_document_matching_identifiers;
