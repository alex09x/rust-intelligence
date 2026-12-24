/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The label that signature help has for a value of a struct, a union or a variant: its declaration.

use super::super::protocol::PositionConverter;
use super::hover_render::def_file;
use super::use_place::attribute;
use crate::lsp::editing::action_parse::mask_comments_and_strings;
use crate::lsp::editing::action_struct_conv_tuple_fields::parse_tuple_fields_clean;
use crate::overlay::OverlayManager;
use ridx_format::{DefKind, ResolvedDefinition};
use ridx_syntax::{lex, Token, TokenKind};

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
    let (mut open, mut before) = (Vec::new(), ' ');
    for (at, c) in text.char_indices() {
        let is_arrow = c == '>' && matches!(before, '-' | '=');
        if open.is_empty() && ends.contains(&c) && !is_arrow {
            return Some(at);
        }
        match c {
            '<' | '(' | '[' | '{' => open.push(c),
            // Not an arrow, nor what is greater: `{ 2 > 1 }`.
            '>' if !is_arrow && open.last() == Some(&'<') => drop(open.pop()),
            // What is less leaves one open in front of it.
            ')' | ']' | '}' => while open.pop() == Some('<') {},
            _ => {}
        }
        before = c;
    }
    None
}

/// `text` with a space for each comment.
fn without_comments(text: &str) -> String {
    let is_comment = |token: &Token| matches!(token.kind, TokenKind::LineComment | TokenKind::BlockComment);
    lex(text).iter().map(|token| if is_comment(token) { " " } else { token.text(text) }).collect()
}

/// `text` without its comments and attributes, which can hold braces and names too.
fn code_of(text: &str) -> String {
    let tokens = lex(text);
    let (mut code, mut i) = (String::new(), 0);
    while let Some(token) = tokens.get(i) {
        let (taken, kept) = match (attribute(&tokens[i..]), token.kind) {
            (Some((taken, _)), _) => (taken, " "),
            (None, TokenKind::LineComment | TokenKind::BlockComment) => (1, " "),
            _ => (1, token.text(text)),
        };
        code.push_str(kept);
        i += taken;
    }
    code
}

/// The text that declares `def`, from its name on or from the start of the line of that, as far as a declaration goes.
fn declared_text(def: &ResolvedDefinition<'_>, is_from_name: bool, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Option<String> {
    if def.start_line == 0 || def.file.is_empty() || def.file == "external" {
        return None;
    }
    let file = def_file(def);
    let file_str = file.to_str().unwrap_or(def.file);
    let mut text = String::new();
    for line_no in def.start_line..=(def.start_line + 30) {
        let line_opt = if let Some(ov) = overlay_mgr.get(file_str) {
            ov.text.lines().nth(line_no.saturating_sub(1) as usize).map(|s| s.to_string())
        } else {
            conv.get_line(file_str, line_no).map(|s| s.to_string())
        };
        let Some(line) = line_opt else { break };
        let skipped = if is_from_name && line_no == def.start_line { name_on_line(&line, def.name, def.start_col)? } else { 0 };
        text.extend([&line[skipped..], "\n"]);
    }
    Some(text)
}

/// The call that makes a value of `def`, with the types of its fields: `struct Pair(u8, u8)`, `enum Shape::Line(u8)`. `None` for one that
/// is no tuple, or that has a field in some configurations only.
pub(super) fn declaration_of_call(def: &ResolvedDefinition<'_>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Option<String> {
    let text = without_comments(&declared_text(def, true, overlay_mgr, conv)?);
    // Of the same length, so that a place in it is one in the text.
    let masked = mask_comments_and_strings(&text);
    let after = masked.strip_prefix(def.name).filter(|_| masked.len() == text.len())?.trim_start();
    let after = match after.strip_prefix('<') {
        Some(generics) => generics[first_outside(generics, &['>'])? + 1..].trim_start(),
        None => after,
    };
    let fields = after.strip_prefix('(')?;
    let (start, len) = (text.len() - fields.len(), first_outside(fields, &[')'])?);
    let fields = parse_tuple_fields_clean(&text[start..start + len])?;
    let types = fields.into_iter().map(|(_, _, ty)| ty).collect::<Vec<_>>().join(", ");
    Some(match def.kind {
        DefKind::Variant | DefKind::VariantCtor => format!("enum {}::{}({types})", def.path.rsplit("::").nth(1)?, def.name),
        _ => format!("struct {}({types})", def.name),
    })
}

/// The declaration whose fields a literal of `def` names, on one line: `pub struct User { name: String, }`, and `enum
/// Shape::Square { side: u32 }` for a variant. `None` for one without named fields.
pub(super) fn declaration_of_literal(def: &ResolvedDefinition<'_>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Option<String> {
    let is_variant = def.kind == DefKind::Variant;
    // Before the name of a variant its line may hold others.
    let text = code_of(&declared_text(def, is_variant, overlay_mgr, conv)?);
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
    Some(if is_variant { format!("enum {}::{declared}", def.path.rsplit("::").nth(1)?) } else { declared })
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
pub struct Noted { /* } */
    /// The `}` of it.
    #[cfg_attr(
        docs, doc = \"}\"
    )]
    pub a: u8, // }
    pub b: u8,
}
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
            declaration_of_literal(&def, &OverlayManager::new(), &mut conv)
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
        // Nor are those of comments and attributes.
        assert_eq!(label(DefKind::Struct, "Noted", 20).as_deref(), Some("pub struct Noted { pub a: u8, pub b: u8, }"));
        // The line was changed since the index saw the name on it, or has the name no more.
        assert_eq!(label_at(DefKind::Variant, "Shape::Square", 7, 20).as_deref(), Some("enum Shape::Square { side: u32 }"));
        assert_eq!(label_at(DefKind::Variant, "Square::Square", 18, 24).as_deref(), Some("enum Square::Square { side: u32 }"));
        assert_eq!(label_at(DefKind::Variant, "Shape::Oval", 7, 18), None);
    }
    #[test]
    fn a_call_is_labelled_with_the_types_of_the_fields() {
        let text = "\
pub struct Pair<F = fn(u8) -> u8>(pub(crate) F, Vec<(u8, u8)>) where F: Copy;
pub struct Flag<const ON: bool = { 3 > 2 && 1 < 2 }>(Vec< // of them
    u8>);
pub struct Unit;
pub enum Shape { Dot, Line(u8), Square { side: u32 } }
pub struct Gated(#[cfg(windows)] u8, u16);
pub struct Noted(
    /// The first ) of them.
    #[doc = \")\"]
    pub u8, // )
    /* ) */ &'static str,
);
";
        let (mut overlays, mut conv) = (OverlayManager::new(), PositionConverter::new());
        overlays.open_document("file:///lib.rs", "/lib.rs", 1, text.to_string());
        let mut label = |kind: DefKind, path: &str| {
            let name = path.rsplit("::").next().unwrap();
            let (line, code) = text.lines().enumerate().find(|(_, line)| line.contains(name)).unwrap();
            let (start_line, start_col, signature) = (line as u32 + 1, code.find(name).unwrap() as u32 + 1, None);
            let (is_macro_expansion, is_reexport, source_root, unit_key, reader_idx) = (false, false, None, None, None);
            let (end_line, end_col) = (start_line, start_col);
            let def = ResolvedDefinition {
                name,
                path,
                kind,
                signature,
                file: "/lib.rs",
                start_line,
                start_col,
                end_line,
                end_col,
                is_macro_expansion,
                is_reexport,
                source_root,
                unit_key,
                reader_idx,
            };
            declaration_of_call(&def, &overlays, &mut conv)
        };
        assert_eq!(label(DefKind::StructCtor, "Pair").as_deref(), Some("struct Pair(F, Vec<(u8, u8)>)"));
        assert_eq!(label(DefKind::Struct, "Flag").as_deref(), Some("struct Flag(Vec< u8>)"));
        assert_eq!(label(DefKind::Variant, "Shape::Line").as_deref(), Some("enum Shape::Line(u8)"));
        assert_eq!(label(DefKind::Struct, "Noted").as_deref(), Some("struct Noted(u8, &'static str)"));
        // No tuple, and one whose fields depend on the configuration.
        assert_eq!([label(DefKind::Struct, "Unit"), label(DefKind::Variant, "Shape::Square"), label(DefKind::Struct, "Gated")], [None, None, None]);
    }
}
