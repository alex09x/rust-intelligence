/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! LSP hover intelligence handler.

use super::super::error::LspResult;
use super::super::protocol::{uri_to_path, PositionConverter};
use super::types_now::{changed_type, is_crate_edited};
use crate::lsp::editing::ident::is_keyword_of_file;
use crate::lsp::navigation::doc_link;
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{raw_names, DefKind, WorkspaceIndex};
use serde_json::{json, Value};

pub fn handle_hover(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> LspResult<Value> {
    let (uri, line_0based, utf16_col_0based) = crate::lsp::params::text_document_position(msg)?;
    let line_1based = line_0based + 1;

    let file = uri_to_path(uri);
    let overlay_opt = overlay_mgr.get(&file);
    let col_1based = if let Some(overlay) = overlay_opt {
        overlay.utf16_col_to_char_col(line_1based, utf16_col_0based)
    } else {
        conv.utf16_col_to_char_col(&file, line_1based, utf16_col_0based)
    };

    if let Some((ws, linked)) = workspace.and_then(|ws| Some((ws, doc_link::at(ws, overlay_mgr, conv, (&file, line_1based, col_1based))?))) {
        return Ok(linked.and_then(|linked| super::hover_unindexed::linked_hover(ws, &file, linked, overlay_mgr, conv)).unwrap_or(Value::Null));
    }

    let line_text = overlay_opt.and_then(|o| o.text.lines().nth(line_0based as usize)).or_else(|| conv.get_line(&file, line_1based)).unwrap_or_default().to_string();

    // A keyword names nothing the index keeps: under `let` it found the enclosing block's `()`, under `mut` the
    // binding's type labelled `let mut: Cart`. (In a doc comment's link it is an item: see `in_comment`.)
    let word = overlay_opt.and_then(|o| o.get_ident_at(line_1based, col_1based)).or_else(|| word_at(&line_text, col_1based).map(str::to_string));
    if word.is_some_and(|word| is_keyword(&word) && is_keyword_of_file(&word, &file)) && !in_comment(overlay_opt, &line_text, line_1based, col_1based) {
        return Ok(Value::Null);
    }

    // 1. The index's hover: at the cursor in a clean buffer; in an edited one, at the line the index compiled for a line
    // the edit left as it was (and whose names no edited import may have changed), so a binding there shows its type
    // as in a clean buffer (`let mut cart: Cart`, not the bare `let cart` of the buffer's own parse).
    if let Some(ws) = workspace {
        let index_pos = match overlay_opt.filter(|o| o.is_dirty()) {
            None => Some((line_1based, col_1based)),
            Some(o) if o.imports_changed_at(line_1based, col_1based) => None,
            // A name the buffer declares on a line the edit added or changed (a new `let x` shadowing the old one)
            // is not what the index recorded here, though this line reads as it did.
            Some(o) if o.find_definition_at(line_1based, col_1based).is_some_and(|d| o.map_line_to_compiled(d.start_line).is_none()) => None,
            Some(o) => o.map_live_to_compiled(line_1based, col_1based),
        };
        if let Some((il, ic)) = index_pos {
            let start_col = word_start_col(conv, overlay_opt, &file, line_1based, col_1based);
            let mut found = ws.hover_at(&file, il, ic);
            let has_type = found.as_ref().is_some_and(|hover| hover.inferred_type.is_some());
            let changed = has_type.then(|| changed_type(ws, overlay_mgr, &file, (line_1based, start_col))).flatten();
            if let (Some(hover), Some(now)) = (&mut found, &changed) {
                hover.inferred_type = now.as_ref().map(|ty| ty.full_display.as_str());
            }
            // The size of a type may be another one after an edit of any item.
            let is_edited = changed.is_some() || is_crate_edited(ws, overlay_mgr, &file);
            // Not a variable whose type nothing tells any more.
            if let Some(hover) = found.filter(|hover| hover.definition.is_some() || hover.inferred_type.is_some()) {
                // A literal names nothing: inside a macro's arguments the index's widest reference there is the call
                // the macro expands to (`println!(.., f(2))` → `std::io::_print`), which is not what the cursor is on.
                if hover.definition.is_some() && is_literal_at(&line_text, col_1based) {
                    return Ok(hover.inferred_type.map_or(Value::Null, |ty| json!({ "contents": { "kind": "markdown", "value": format!("```rust\n{ty}\n```") } })));
                }
                if let (None, Some(ty)) = (&hover.definition, hover.inferred_type) {
                    // The pattern's own position, in the coordinates the index recorded (the name's line may differ).
                    let layout_at = |l0: u32, c: u32| {
                        if is_edited {
                            return None;
                        }
                        let (cl, cc) = match overlay_opt.filter(|o| o.is_dirty()) {
                            Some(o) => o.map_live_to_compiled(l0 + 1, c)?,
                            None => (l0 + 1, c),
                        };
                        ws.note_at(&file, cl, cc, ridx_format::NOTE_LAYOUT).map(str::to_string)
                    };
                    let src = overlay_opt.map(|o| std::borrow::Cow::Borrowed(o.text.as_str())).or_else(|| std::fs::read_to_string(&file).ok().map(std::borrow::Cow::Owned));
                    if let Some(h) = src.as_deref().and_then(|s| super::hover_binding::binding_hover(s, line_0based, col_1based, ty, &layout_at)) {
                        return Ok(h);
                    }
                }
                let call_args = ws.note_at(&file, il, start_col, ridx_format::NOTE_CALL_ARGS).filter(|_| changed.is_none());
                let at_definition = hover.definition.as_ref().is_some_and(|d| d.start_line == il && d.start_col == start_col && file.ends_with(d.file.trim_start_matches("./")));
                let cursor = HoverCursor { call_args, at_definition, is_edited };
                return Ok(format_hover_full(&hover, Some(ws), Some(overlay_mgr), Some(conv), Some(&file), cursor));
            }
        }
    }

    // 2. Check overlay definition and inferred signature (for dirty buffers or when index has no info)
    if let Some(def) = overlay_mgr.find_definition_at(&file, line_1based, col_1based) {
        return Ok(super::hover_unindexed::declaration_hover(workspace, overlay_mgr, conv, &file, &def));
    }

    if let Some(ws) = workspace {
        // 3. A name the index keeps nothing for: code typed since it compiled, or a path it records no reference at
        // (a `use` item): resolved as completion resolves it.
        let edited = overlay_opt.is_some_and(|o| o.is_dirty());
        if let Some(v) = super::hover_unindexed::hover_unindexed(ws, &file, &line_text, overlay_opt, edited, line_1based, col_1based, overlay_mgr, conv) {
            return Ok(v);
        }
    }

    // 4. A primitive type (`usize`): its docs in `core`, as in rust-analyzer.
    Ok(crate::lsp::navigation::primitive::hover(&line_text, col_1based).unwrap_or(Value::Null))
}

/// Whether the place on the line `line_text` is in a comment. Of what stands there only the links of a doc comment are
/// asked about (see `off_token`), and such a link names an item without its `r#`: `` [`crate::type::make`] ``.
pub(super) fn in_comment(overlay: Option<&DocumentOverlay>, line_text: &str, line: u32, col: u32) -> bool {
    match overlay {
        Some(o) => {
            let at = o.line_char_col_to_byte(line, col);
            o.opaque.iter().any(|&(start, end)| (start..end).contains(&at) && o.text[start..].starts_with('/'))
        }
        None => line_text.trim_start().starts_with("//"),
    }
}

/// Keywords whose hover is no name of the program (`self`, `Self`, `crate`, `super` name something and are not here).
fn is_keyword(word: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "as", "async", "await", "break", "const", "continue", "dyn", "else", "enum", "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut",
        "pub", "ref", "return", "static", "struct", "trait", "type", "unsafe", "use", "where", "while",
    ];
    KEYWORDS.contains(&word)
}

/// The identifier at the 1-based character column `col` of `line`, a raw one with its `r#`: `r#type` is a name, not the
/// keyword.
fn word_at(line: &str, col: u32) -> Option<&str> {
    let last = line.char_indices().next_back()?.0;
    let at = line.char_indices().nth(col.saturating_sub(1) as usize).map_or(last, |(at, _)| at);
    raw_names::token_at(line, at).filter(|name| at < name.end).map(|name| &line[name])
}

/// Whether the 1-based character column `col` of `line` is on a literal: a number, or inside a string or char literal.
fn is_literal_at(line: &str, col: u32) -> bool {
    let chars: Vec<char> = line.chars().collect();
    let at = (col.saturating_sub(1) as usize).min(chars.len());
    let mut in_str = false;
    let mut k = 0;
    while k < at {
        match chars[k] {
            '\\' if in_str => k += 1,
            '"' => in_str = !in_str,
            '/' if !in_str && chars.get(k + 1) == Some(&'/') => return false,
            _ => {}
        }
        k += 1;
    }
    if in_str {
        // `{name}` inside a format string names a binding, as rust-analyzer resolves it.
        let open_brace = chars[..at].iter().rposition(|&c| c == '{' || c == '}' || c == '"').is_some_and(|i| chars[i] == '{');
        return !open_brace;
    }
    if chars.get(at) == Some(&'"') {
        return true;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut s = at;
    while s > 0 && is_word(chars[s - 1]) {
        s -= 1;
    }
    chars.get(s).is_some_and(|c| c.is_ascii_digit()) && chars.get(at).is_some_and(|&c| is_word(c))
}

#[cfg(test)]
mod literal_tests {
    #[test]
    fn test_keywords_and_raw_identifiers_under_the_cursor() {
        let line = "    let r#type = r#match + mut_count;";
        assert_eq!(super::word_at(line, 6), Some("let"));
        assert!(super::is_keyword("let"));
        // A raw identifier keeps its `r#`, from every place in it.
        assert_eq!([9, 10, 11, 12, 14].map(|col| super::word_at(line, col)), [Some("r#type"); 5]);
        assert_eq!([super::word_at(line, 15), super::word_at(line, 19), super::word_at(line, 22)], [None, Some("r#match"), Some("r#match")]);
        assert!(!super::is_keyword("r#type") && !super::is_keyword(super::word_at(line, 30).unwrap()), "`mut_count` is no `mut`");
    }

    #[test]
    fn test_literals_under_the_cursor() {
        let line = r#"    println!("{} {x}", s.len(), double(2), 0x1F, "a\"b");"#;
        let col = |needle: &str, k: usize| line.find(needle).unwrap() as u32 + 1 + k as u32;
        assert!(super::is_literal_at(line, col("2)", 0)), "a number");
        assert!(super::is_literal_at(line, col("0x1F", 2)), "a hex number");
        assert!(super::is_literal_at(line, col("{} ", 0)), "inside a format string");
        assert!(!super::is_literal_at(line, col("{x}", 1)), "an inline format argument names a binding");
        assert!(super::is_literal_at(line, col(r#"a\"b"#, 3)), "past an escaped quote");
        assert!(!super::is_literal_at(line, col("double", 2)));
        assert!(!super::is_literal_at(line, col("len", 1)));
    }
}

#[cfg(test)]
pub(crate) fn format_hover(hover: &ridx_format::WorkspaceHover, ws: Option<&WorkspaceIndex>) -> Value {
    format_hover_full(hover, ws, None, None, None, HoverCursor::default())
}

/// What hover knows about the cursor beyond the definition under it.
#[derive(Default, Clone, Copy)]
pub(crate) struct HoverCursor<'a> {
    /// The call's generic arguments when the cursor is on a callee name.
    pub call_args: Option<&'a str>,
    /// Whether the cursor is on the definition's own name (layouts show there, as in rust-analyzer).
    pub at_definition: bool,
    /// Whether the sizes that the index has may be old.
    pub is_edited: bool,
}

/// The 1-based char column where the identifier under `col` starts (notes are recorded at a name's start).
fn word_start_col(conv: &mut PositionConverter, overlay: Option<&crate::overlay::DocumentOverlay>, file: &str, line: u32, col: u32) -> u32 {
    let text = match overlay {
        Some(o) => o.text.lines().nth(line.saturating_sub(1) as usize).map(str::to_string),
        None => conv.get_line(file, line).map(str::to_string),
    };
    let Some(text) = text else { return col };
    let at = text.char_indices().nth(col.saturating_sub(1) as usize).map_or(text.len(), |(at, _)| at);
    raw_names::token_at(&text, at).map_or(col, |name| raw_names::columns(&text, &name).0)
}

pub(crate) fn format_hover_full(
    hover: &ridx_format::WorkspaceHover,
    ws: Option<&WorkspaceIndex>,
    overlay_mgr: Option<&OverlayManager>,
    mut conv: Option<&mut PositionConverter>,
    cursor_file: Option<&str>,
    cursor: HoverCursor<'_>,
) -> Value {
    // Its declaration and docs are read from the file as it is now, where its lines may have moved since it was indexed.
    let now = hover.definition.as_ref().map(|d| crate::lsp::navigation::place::as_of_now(ws, d, overlay_mgr));
    if let (Some(d), Some(w), Some(c)) = (hover.definition.as_ref(), ws, conv.as_deref_mut()) {
        let now = now.as_ref().unwrap_or(d);
        // The source-based renderer reads arbitrary (macro-generated, std) source; a slip must cost the layout, not the server.
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let has_layout = (cursor.at_definition || d.kind == DefKind::Local) && !cursor.is_edited;
            let layout = has_layout.then(|| w.note_at_definition(d, ridx_format::NOTE_LAYOUT)).flatten();
            super::hover_render::render_hover(now, hover.inferred_type, cursor.call_args, layout, w, overlay_mgr, c)
        }));
        if let Ok(Some(mut text)) = rendered {
            if let Some(prov) = super::hover_enrich::format_provenance_and_blast_radius(now, d, w) {
                text.push_str(if text.contains("\n---\n") { "\n\n" } else { "\n\n---\n\n" });
                text.push_str(&prov);
            }
            return json!({ "contents": { "kind": "markdown", "value": text } });
        }
    }
    let mut blocks = Vec::new();
    if let Some(ref d) = hover.definition {
        match d.kind {
            DefKind::Variant | DefKind::VariantCtor => {
                if let Some((enum_path, _)) = d.path.rsplit_once("::") {
                    let cname = d.reader_idx.and_then(|idx| ws.and_then(|w| w.readers().get(idx))).map(|r| r.crate_name()).unwrap_or("");
                    blocks.push(ridx_format::item_path::full(enum_path, cname).into_owned());
                }
                if let Some(sig) = d.signature {
                    blocks.push(sig.strip_prefix("variant ").unwrap_or(sig).to_string());
                } else {
                    blocks.push(d.name.to_string());
                }
            }
            DefKind::AssocFn => {
                if let Some(sig) = d.signature {
                    blocks.push(format_signature(d.name, sig));
                } else {
                    blocks.push(format!("fn {}", d.name));
                }
            }
            DefKind::AssocTy | DefKind::TyAlias => {
                if let Some(sig) = d.signature {
                    if sig.starts_with("type ") || sig.contains(" type ") {
                        blocks.push(sig.to_string());
                    } else if sig.is_empty() {
                        blocks.push(format!("type {}", d.name));
                    } else {
                        blocks.push(format!("type {}: {sig}", d.name));
                    }
                } else if let Some(ref mut c) = conv {
                    if let Some(src_hdr) = super::hover_enrich::extract_source_decl_header(now.as_ref().unwrap_or(d), ws, overlay_mgr, c) {
                        blocks.push(src_hdr);
                    } else {
                        blocks.push(format!("type {}", d.name));
                    }
                } else {
                    blocks.push(format!("type {}", d.name));
                }
            }
            DefKind::Macro => {
                if let Some(sig) = d.signature {
                    blocks.push(sig.to_string());
                } else {
                    blocks.push(format!("macro_rules! {}", d.name));
                }
            }
            DefKind::Mod => {
                let mname = if d.name.is_empty() { d.reader_idx.and_then(|idx| ws.and_then(|w| w.readers().get(idx))).map(|r| r.crate_name()).unwrap_or("") } else { d.name };
                blocks.push(format!("mod {mname}"));
            }
            _ => {
                if let Some(sig) = d.signature {
                    blocks.push(format_signature(d.name, sig));
                } else if let Some(ref mut c) = conv {
                    if let Some(src_hdr) = super::hover_enrich::extract_source_decl_header(now.as_ref().unwrap_or(d), ws, overlay_mgr, c) {
                        blocks.push(src_hdr);
                    } else {
                        blocks.push(format!("{} {}", d.kind.as_str(), d.name));
                    }
                } else {
                    blocks.push(format!("{} {}", d.kind.as_str(), d.name));
                }
            }
        }
    }
    let show_inferred_type = hover.definition.as_ref().is_none_or(|d| {
        !matches!(
            d.kind,
            DefKind::Mod
                | DefKind::Struct
                | DefKind::Enum
                | DefKind::Union
                | DefKind::Trait
                | DefKind::TyAlias
                | DefKind::AssocTy
                | DefKind::Variant
                | DefKind::VariantCtor
                | DefKind::Macro
                | DefKind::Use
        )
    });
    if show_inferred_type {
        if let Some(t) = hover.inferred_type {
            if !blocks.iter().any(|p| p.contains(t)) {
                if let Some(last) = blocks.last_mut() {
                    last.push_str(&format!("\nType: {t}"));
                } else {
                    blocks.push(format!("Type: {t}"));
                }
            }
        }
    }
    let mut hover_text = blocks.into_iter().map(|b| format!("```rust\n{b}\n```")).collect::<Vec<_>>().join("\n\n");

    if let Some(ref d) = hover.definition {
        let mut extra_sections = Vec::new();
        if let Some(ref mut c) = conv {
            if let Some(doc) = super::hover_enrich::extract_source_doc_comment(now.as_ref().unwrap_or(d), ws, overlay_mgr, c, cursor_file) {
                extra_sections.push(doc);
            }
        }
        if let Some(w) = ws {
            if let Some(prov) = super::hover_enrich::format_provenance_and_blast_radius(now.as_ref().unwrap_or(d), d, w) {
                extra_sections.push(prov);
            }
        }
        if !extra_sections.is_empty() {
            hover_text.push_str("\n---\n");
            hover_text.push_str(&extra_sections.join("\n\n"));
        }
    }

    json!({
        "contents": {
            "kind": "markdown",
            "value": hover_text
        }
    })
}

pub(crate) fn format_signature(name: &str, sig: &str) -> String {
    let s = if let Some(stripped) = sig.strip_prefix("for<") {
        if let Some(idx) = stripped.find("> ") {
            &stripped[idx + 2..]
        } else {
            sig
        }
    } else {
        sig
    };

    if let Some(rest) = s.strip_prefix("fn(") {
        let mut decl = format!("fn {name}(");
        let normalized = rest.replacen("&'a mut Self", "&mut self", 1).replacen("&mut Self", "&mut self", 1).replacen("&'a Self", "&self", 1).replacen("&Self", "&self", 1);
        decl.push_str(&normalized);
        decl
    } else {
        sig.to_string()
    }
}
