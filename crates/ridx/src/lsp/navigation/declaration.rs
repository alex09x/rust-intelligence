/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! LSP `textDocument/declaration` handler: resolves trait-impl associated items to their
//! trait declaration and modules to their `mod name;`, delegates standard definitions to `handle_definition`, and supports
//! declaration tokens inside multi-line raw string test fixtures.

use super::doc_link::Linked;
use super::unsaved_name::UnsavedName;
use super::{handle_definition, place};
use crate::lsp::protocol::{path_to_uri, uri_to_path, PositionConverter};
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
use serde_json::{json, Value};

const DECL_KEYWORDS: &[&str] = &["fn", "struct", "enum", "trait", "type", "union", "const", "static", "mod"];

pub fn handle_declaration(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Value {
    let uri = msg["params"]["textDocument"]["uri"].as_str().unwrap_or("");
    let file = uri_to_path(uri);
    let line_0based = msg["params"]["position"]["line"].as_u64().unwrap_or(0) as u32;
    let utf16_col_0based = msg["params"]["position"]["character"].as_u64().unwrap_or(0) as u32;
    let line_1based = line_0based + 1;

    let overlay_opt = overlay_mgr.get(&file);
    let col_1based = if let Some(overlay) = overlay_opt {
        overlay.utf16_col_to_char_col(line_1based, utf16_col_0based)
    } else {
        conv.utf16_col_to_char_col(&file, line_1based, utf16_col_0based)
    };

    let linked = workspace.and_then(|ws| super::doc_link::at(ws, overlay_mgr, conv, (&file, line_1based, col_1based)));
    if let (Some(ws), Some(linked)) = (workspace, linked) {
        let Some(linked) = linked else { return Value::Null };
        let declared = if let Linked::Item(UnsavedName { def: Some(def), .. }) = &linked { declaration_of(ws, def, overlay_mgr, conv) } else { None };
        return declared.or_else(|| linked.location(ws, overlay_mgr, conv)).unwrap_or(Value::Null);
    }

    if let Some(ws) = workspace {
        let (query_line, query_col) = if let Some(overlay) = overlay_opt.filter(|o| o.is_dirty()) {
            if overlay.imports_changed_at(line_1based, col_1based) {
                (0, 0)
            } else {
                overlay.map_live_to_compiled(line_1based, col_1based).unwrap_or((0, 0))
            }
        } else {
            (line_1based, col_1based)
        };

        if query_line > 0 {
            if let Some(v) = ws.find_definition_at(&file, query_line, query_col).and_then(|def| declaration_of(ws, &def, overlay_mgr, conv)) {
                return v;
            }
        }
    }

    // A method added to a trait impl since the last index: its declaration is still the trait's, which its definition
    // is not (review of PR #37).
    if let Some(v) = super::syntactic::trait_member_declaration(&file, overlay_mgr, line_0based, utf16_col_0based, workspace, conv) {
        return v;
    }
    let res = handle_definition(msg, workspace, overlay_mgr, conv);
    if !res.is_null() {
        return res;
    }

    if let Some((sc, ec)) = raw_string_fixture_decl_cols(&file, line_1based, col_1based, overlay_mgr) {
        let start_u16 = conv.char_col_to_utf16_col(&file, line_1based, sc);
        let end_u16 = conv.char_col_to_utf16_col(&file, line_1based, ec);
        return json!({
            "uri": path_to_uri(&file),
            "range": {
                "start": { "line": line_0based, "character": start_u16 },
                "end": { "line": line_0based, "character": end_u16 }
            }
        });
    }
    Value::Null
}

/// Where `def` is declared, when that is another place than where it is defined: in a trait, or the `mod name;` of a module.
fn declaration_of(ws: &WorkspaceIndex, def: &ResolvedDefinition<'_>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
    let is_module = def.kind == DefKind::Mod && !ws.is_crate_root(def) && is_named_there(def, overlay_mgr, conv);
    let d = ws.find_trait_item_declaration(def).or_else(|| is_module.then(|| def.clone()))?;
    let path = super::type_definition_parse::on_disk(d.resolved_path());
    let path = path.to_str().unwrap_or(d.file);
    place::of_name(ws, path, d.name, (d.start_line, d.start_col), (d.end_line, d.end_col), overlay_mgr, conv)
}

/// Whether the source has the module's name at its place: the root of a crate, whose place is its whole file, has none.
fn is_named_there(def: &ResolvedDefinition<'_>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> bool {
    let path = super::type_definition_parse::on_disk(def.resolved_path());
    let path = path.to_str().unwrap_or(def.file);
    // An edited buffer has the name where the index had it, on another line; the caller checks it is still there.
    if overlay_mgr.get(path).is_some_and(|o| o.is_dirty()) {
        return !def.name.is_empty() && def.start_line == def.end_line;
    }
    let name = def.name.strip_prefix("r#").unwrap_or(def.name);
    let line = conv.get_line(path, def.start_line).map(|l| l.chars().skip(def.start_col.saturating_sub(1) as usize).collect::<String>());
    !name.is_empty() && line.is_some_and(|l| l.strip_prefix("r#").unwrap_or(&l).strip_prefix(name).is_some_and(|rest| !rest.starts_with(|c: char| c == '_' || c.is_alphanumeric())))
}

fn raw_string_fixture_decl_cols(file: &str, line_1based: u32, col_1based: u32, overlay_mgr: &OverlayManager) -> Option<(u32, u32)> {
    let owned;
    let text = if let Some(ov) = overlay_mgr.get(file) {
        ov.text.as_str()
    } else {
        owned = std::fs::read_to_string(file).ok()?;
        owned.as_str()
    };
    let line_idx = (line_1based as usize).checked_sub(1)?;
    let mut line_start_byte = 0usize;
    let mut cur_line = 0usize;
    for (idx, b) in text.bytes().enumerate() {
        if cur_line == line_idx {
            line_start_byte = idx;
            break;
        }
        if b == b'\n' {
            cur_line += 1;
        }
    }
    if cur_line != line_idx || !is_in_multiline_raw_string(&text[..line_start_byte]) {
        return None;
    }
    let rest = &text[line_start_byte..];
    let line_str = rest.split('\n').next()?.trim_end_matches('\r');
    let (at, _) = line_str.char_indices().nth((col_1based as usize).checked_sub(1)?)?;
    let name = raw_names::token_at(line_str, at).filter(|name| at < name.end)?;
    let before = line_str[..name.start].trim_end();
    let has_decl_kw = DECL_KEYWORDS.iter().any(|&kw| before.strip_suffix(kw).is_some_and(|prefix| !prefix.ends_with(|c: char| c.is_alphanumeric() || c == '_')));
    has_decl_kw.then(|| raw_names::columns(line_str, &name))
}

fn is_in_multiline_raw_string(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let ch = bytes[i];
        if ch == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
        } else if ch == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            while i < n && depth > 0 {
                if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if i + 1 < n && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else if matches!(ch, b'r' | b'b' | b'c') && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'_' | b'\'' | b'"'))) {
            let mut j = if matches!(ch, b'b' | b'c') {
                if i + 1 < n && bytes[i + 1] == b'r' {
                    i + 2
                } else {
                    i += 1;
                    continue;
                }
            } else {
                i + 1
            };
            let mut hashes = 0usize;
            while j < n && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < n && bytes[j] == b'"' {
                j += 1;
                let mut closed = false;
                while j < n {
                    if bytes[j] == b'"' && j + hashes < n && bytes[j + 1..j + 1 + hashes].iter().all(|&b| b == b'#') {
                        j += 1 + hashes;
                        closed = true;
                        break;
                    }
                    j += 1;
                }
                if !closed {
                    return true;
                }
                i = j;
            } else {
                i += 1;
            }
        } else if ch == b'"' {
            i += 1;
            while i < n && bytes[i] != b'"' {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
        } else {
            i += 1;
        }
    }
    false
}
