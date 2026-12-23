/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Signature help callee extraction and declaration formatting helpers.

use super::super::protocol::PositionConverter;
use super::hover::format_signature;
use super::hover_enrich::extract_source_decl_header;
use crate::overlay::OverlayManager;
use ridx_format::{DefKind, ResolvedDefinition, WorkspaceIndex};
use serde_json::{json, Value};

fn is_non_callee_keyword(w: &str) -> bool {
    matches!(
        w,
        "if" | "while"
            | "match"
            | "for"
            | "return"
            | "let"
            | "in"
            | "else"
            | "loop"
            | "where"
            | "type"
            | "fn"
            | "impl"
            | "trait"
            | "struct"
            | "enum"
            | "mod"
            | "unsafe"
            | "async"
            | "const"
    )
}

pub(crate) fn extract_callee_before_delim(chars: &[char], delim_pos: usize) -> Option<(usize, usize, bool)> {
    let mut name_end = delim_pos;
    while name_end > 0 && chars[name_end - 1].is_whitespace() {
        name_end -= 1;
    }
    if name_end > 0 && chars[name_end - 1] == '>' {
        let mut depth = 1i32;
        name_end -= 1;
        while name_end > 0 && depth > 0 {
            name_end -= 1;
            if chars[name_end] == '>' {
                depth += 1;
            } else if chars[name_end] == '<' {
                depth -= 1;
            }
        }
        if name_end >= 2 && chars[name_end - 1] == ':' && chars[name_end - 2] == ':' {
            name_end -= 2;
        }
    }
    while name_end > 0 && chars[name_end - 1].is_whitespace() {
        name_end -= 1;
    }
    let mut is_macro = false;
    if name_end > 0 && chars[name_end - 1] == '!' {
        is_macro = true;
        name_end -= 1;
    }
    let mut name_start = name_end;
    while name_start > 0 && (chars[name_start - 1] == '_' || chars[name_start - 1].is_alphanumeric()) {
        name_start -= 1;
    }
    if name_start == name_end {
        return None;
    }
    let ident: String = chars[name_start..name_end].iter().collect();
    if is_non_callee_keyword(&ident) {
        return None;
    }
    Some((name_start, name_end, is_macro))
}

/// The byte at which `name` stands in `line` as a word of its own: the place nearest to the 1-based character column `col`,
/// where the index saw it.
fn name_on_line(line: &str, name: &str, col: u32) -> Option<usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let words = line.match_indices(name).map(|(at, _)| at).filter(|&at| !line[..at].ends_with(is_word) && !line[at + name.len()..].starts_with(is_word));
    words.min_by_key(|&at| (line[..at].chars().count() + 1).abs_diff(col as usize))
}

/// The first of `ends` in `text` outside generics, parentheses and brackets, which can hold braces too: `struct A<const N:
/// usize = { 4 }> {`.
fn first_outside(text: &str, ends: &[char]) -> Option<usize> {
    let (mut depth, mut before) = (0usize, ' ');
    for (at, c) in text.char_indices() {
        if depth == 0 && ends.contains(&c) {
            return Some(at);
        }
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' if matches!(before, '-' | '=') => {}
            '>' | ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        before = c;
    }
    None
}

/// The declaration whose fields a literal of `def` names, on one line: `pub struct User { name: String, }`, and `enum
/// shapes::Shape::Square { side: u32 }` for a variant. `None` for one without named fields.
fn extract_struct_literal_header(def: &ResolvedDefinition<'_>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Option<String> {
    if def.start_line == 0 || def.file.is_empty() || def.file == "external" {
        return None;
    }
    let resolved = def.resolved_path();
    let file_str = resolved.to_str().unwrap_or(def.file);
    let is_variant = def.kind == DefKind::Variant;
    let mut text = String::new();
    for line_no in def.start_line..=(def.start_line + 30) {
        let line_opt = if let Some(ov) = overlay_mgr.get(file_str) {
            ov.text.lines().nth(line_no.saturating_sub(1) as usize).map(|s| s.to_string())
        } else {
            conv.get_line(file_str, line_no).map(|s| s.to_string())
        };
        let Some(raw) = line_opt else { break };
        // Before the name of a variant its line may hold others.
        let skipped = if is_variant && line_no == def.start_line { name_on_line(&raw, def.name, def.start_col)? } else { 0 };
        let clean = raw[skipped..].split("//").next().unwrap_or("").trim();
        if !clean.is_empty() && !clean.starts_with("#[") {
            text.extend([" ", clean]);
        }
    }
    // What ends the declaration of a unit or a tuple comes before any brace.
    let ends: &[char] = if is_variant { &['{', '(', ',', '=', '}'] } else { &['{', ';'] };
    let open = first_outside(&text, ends).filter(|&at| text[at..].starts_with('{'))?;
    let mut depth = 0usize;
    let close = text[open..].char_indices().find_map(|(at, c)| {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(open + at + 1)
    });
    let declared = text[..close.unwrap_or(text.len())].split_whitespace().collect::<Vec<_>>().join(" ");
    Some(if is_variant { format!("enum {}::{declared}", def.path.rsplit_once("::").map_or(def.name, |(owner, _)| owner)) } else { declared })
}

pub(crate) fn format_resolved_def_sig(
    def: &ResolvedDefinition<'_>,
    callee_name: &str,
    is_brace_literal: bool,
    ws: &WorkspaceIndex,
    overlay_mgr: &OverlayManager,
    conv: &mut PositionConverter,
) -> Option<String> {
    if is_brace_literal {
        let (keyword, name) = match def.kind {
            DefKind::Struct => ("struct", def.name),
            DefKind::Union => ("union", def.name),
            DefKind::Variant => ("enum", def.path),
            _ => return None,
        };
        let now = crate::lsp::navigation::place::as_of_now(Some(ws), def, Some(overlay_mgr));
        return extract_struct_literal_header(&now, overlay_mgr, conv).or_else(|| Some(format!("{keyword} {name} {{ }}")));
    }
    if let Some(sig) = def.signature {
        if sig.starts_with(&format!("fn {callee_name}")) || sig.starts_with(&format!("pub fn {callee_name}")) {
            return Some(sig.to_string());
        }
    }
    if matches!(def.kind, DefKind::Fn | DefKind::AssocFn | DefKind::Struct | DefKind::StructCtor) {
        if let Some(hdr) = extract_source_decl_header(def, Some(ws), Some(overlay_mgr), conv) {
            if hdr.contains('(') && hdr.contains(')') {
                return Some(hdr);
            }
        }
    }
    if matches!(def.kind, DefKind::Variant | DefKind::VariantCtor) {
        if let Some(sig) = def.signature {
            let clean = sig.strip_prefix("variant ").unwrap_or(sig);
            if clean.contains('(') {
                return Some(format!("enum {clean}"));
            }
            return Some(format!("enum {clean}(_)"));
        }
        return Some(format!("enum {}(_)", def.name));
    }
    if matches!(def.kind, DefKind::Struct | DefKind::StructCtor) {
        return Some(format!("struct {}(_)", def.name));
    }
    if def.kind == DefKind::Macro {
        if matches!(callee_name, "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne") {
            return Some(format!("fn {callee_name}(left, right)"));
        }
        return Some(format!("fn {callee_name}(...)"));
    }
    def.signature.map(|sig| format_signature(callee_name, sig))
}

pub(crate) fn is_self_receiver_param(param: &str) -> bool {
    let p = param.trim();
    matches!(p, "self" | "Self" | "&self" | "&mut self" | "mut self" | "&Self" | "&mut Self" | "self: Self" | "self: &Self" | "self: &mut Self")
        || p.starts_with("self:")
        || p.starts_with("mut self:")
        || (p.starts_with("&'") && (p.ends_with(" self") || p.ends_with(" Self")))
        || (!p.contains(':') && (p.ends_with(" self>") || p.ends_with(" Self>") || p.ends_with("&self>") || p.ends_with("&Self>")))
}

fn find_param_delimiters(sig: &str) -> Option<(usize, usize)> {
    let search_from = if let Some(idx) = sig.find("fn ") {
        idx + 3
    } else if let Some(rest) = sig.trim_start().strip_prefix("pub(") {
        let lead = sig.len() - sig.trim_start().len();
        rest.find(')').map(|close| lead + 4 + close + 1).unwrap_or(0)
    } else {
        0
    };
    let mut angle_depth = 0i32;
    let mut inner_paren_depth = 0i32;
    let mut prev_ch = '\0';
    let mut open_found = None;
    for (rel_idx, ch) in sig[search_from..].char_indices() {
        if angle_depth > 0 {
            if ch == '(' {
                inner_paren_depth += 1;
            } else if ch == ')' {
                inner_paren_depth = (inner_paren_depth - 1).max(0);
            } else if ch == '<' && inner_paren_depth == 0 {
                angle_depth += 1;
            } else if ch == '>' && inner_paren_depth == 0 && prev_ch != '-' && prev_ch != '=' {
                angle_depth -= 1;
            }
            prev_ch = ch;
            continue;
        }
        if ch == '<' {
            angle_depth = 1;
        } else if ch == '(' || ch == '{' {
            open_found = Some((search_from + rel_idx, ch, if ch == '(' { ')' } else { '}' }));
            break;
        }
        prev_ch = ch;
    }
    let (open_byte, open_ch, close_ch) = open_found?;
    let mut depth = 1i32;
    for (rel_idx, ch) in sig[open_byte + 1..].char_indices() {
        if ch == open_ch {
            depth += 1;
        } else if ch == close_ch {
            depth -= 1;
            if depth == 0 {
                return Some((open_byte, open_byte + 1 + rel_idx));
            }
        }
    }
    None
}

pub(crate) fn extract_parameters_from_sig(sig: &str, is_dot_call: bool) -> Vec<Value> {
    let Some((start, end)) = find_param_delimiters(sig) else {
        return Vec::new();
    };
    let inner = &sig[start + 1..end];
    let mut params = Vec::new();
    let mut cur_param = String::new();
    let mut depth = 0i32;
    let mut prev_c = '\0';
    for c in inner.chars() {
        match c {
            '<' | '(' | '[' | '{' => {
                depth += 1;
                cur_param.push(c);
            }
            '>' if prev_c == '-' || prev_c == '=' => {
                cur_param.push(c);
            }
            '>' | ')' | ']' | '}' => {
                if depth > 0 {
                    depth -= 1;
                }
                cur_param.push(c);
            }
            ',' if depth == 0 => {
                let trimmed = cur_param.trim();
                if !trimmed.is_empty() {
                    params.push(json!({ "label": trimmed }));
                }
                cur_param.clear();
            }
            _ => cur_param.push(c),
        }
        prev_c = c;
    }
    let trimmed = cur_param.trim();
    if !trimmed.is_empty() {
        params.push(json!({ "label": trimmed }));
    }
    if is_dot_call && !params.is_empty() {
        if let Some(first_lbl) = params[0]["label"].as_str() {
            if is_self_receiver_param(first_lbl) {
                params.remove(0);
            }
        }
    }
    params
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_literal_is_labelled_with_its_own_declaration_only() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lib.rs");
        let text = "\
pub struct User<T> where T: Clone {
    // The name.
    pub name: T,
}
pub struct Unit;
pub struct Pair(u8, u8);
pub enum Shape { Dot, Line(u8), Square { side: u32 }, Rect { w: u32, h: u32 } }
pub enum Outcome {
    #[default]
    Done,
    Failed {
        why: String,
    },
}
pub struct Buffer<const N: usize = { 4 }> where [u8; N]: Sized {
    pub data: [u8; N],
}
pub enum Square { Round, Square { side: u32 } }
pub fn after() {}
";
        std::fs::write(&file, text).unwrap();
        let mut conv = PositionConverter::new();
        let mut label_at = |kind: DefKind, path: &str, line: u32, start_col: u32| {
            let name = path.rsplit("::").next().unwrap();
            let def = ResolvedDefinition {
                name,
                path,
                kind,
                signature: None,
                file: file.to_str().unwrap(),
                start_line: line,
                start_col,
                end_line: line,
                end_col: start_col + name.len() as u32,
                is_macro_expansion: false,
                is_reexport: false,
                source_root: None,
                unit_key: None,
                reader_idx: None,
            };
            extract_struct_literal_header(&def, &OverlayManager::new(), &mut conv)
        };
        let mut label = |kind: DefKind, path: &str, line: u32| {
            let name = path.rsplit("::").next().unwrap();
            label_at(kind, path, line, text.lines().nth(line as usize - 1).unwrap().find(name).unwrap() as u32 + 1)
        };
        assert_eq!(label(DefKind::Struct, "User", 1).as_deref(), Some("pub struct User<T> where T: Clone { pub name: T, }"));
        assert_eq!(label(DefKind::Struct, "Unit", 5), None);
        assert_eq!(label(DefKind::Struct, "Pair", 6), None);
        assert_eq!(label(DefKind::Variant, "Shape::Dot", 7), None);
        assert_eq!(label(DefKind::Variant, "Shape::Line", 7), None);
        assert_eq!(label(DefKind::Variant, "Shape::Square", 7).as_deref(), Some("enum Shape::Square { side: u32 }"));
        assert_eq!(label(DefKind::Variant, "Shape::Rect", 7).as_deref(), Some("enum Shape::Rect { w: u32, h: u32 }"));
        assert_eq!(label(DefKind::Variant, "Outcome::Done", 10), None);
        assert_eq!(label(DefKind::Variant, "Outcome::Failed", 11).as_deref(), Some("enum Outcome::Failed { why: String, }"));
        // Braces in the generics are not those of the fields.
        let buffer = "pub struct Buffer<const N: usize = { 4 }> where [u8; N]: Sized { pub data: [u8; N], }";
        assert_eq!(label(DefKind::Struct, "Buffer", 15).as_deref(), Some(buffer));
        // The line was changed since the index saw the name on it, or has the name no more.
        assert_eq!(label_at(DefKind::Variant, "Shape::Square", 7, 20).as_deref(), Some("enum Shape::Square { side: u32 }"));
        assert_eq!(label_at(DefKind::Variant, "Square::Square", 18, 24).as_deref(), Some("enum Square::Square { side: u32 }"));
        assert_eq!(label_at(DefKind::Variant, "Shape::Oval", 7, 18), None);
    }
}
