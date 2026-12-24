/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! LSP signature help intelligence handler.

use super::super::error::LspResult;
use super::super::protocol::{uri_to_path, PositionConverter};
use super::hover::format_signature;
use super::signature_decl::{opens_body, opens_declaration};
use super::signature_fmt::{extract_callee_before_delim, extract_parameters_from_sig, format_resolved_def_sig};
use crate::lsp::navigation::{place::as_of_now, unsaved_name::UnsavedName};
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{item_path, raw_names, DefKind, WorkspaceIndex};
use ridx_syntax::sema_fn::norm_ident;
use serde_json::{json, Value};

fn safe_slice(text: &str, raw_start: usize, raw_end: usize) -> &str {
    let mut start = raw_start.min(text.len());
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let mut end = raw_end.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    if start <= end {
        &text[start..end]
    } else {
        ""
    }
}

pub fn handle_signature_help(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> LspResult<Value> {
    let (uri, line_0based, utf16_col_0based) = crate::lsp::params::text_document_position(msg)?;
    let line_1based = line_0based + 1;

    let file = uri_to_path(uri);
    let overlay_opt = overlay_mgr.get(&file);
    let col_1based = if let Some(overlay) = overlay_opt {
        overlay.utf16_col_to_char_col(line_1based, utf16_col_0based)
    } else {
        conv.utf16_col_to_char_col(&file, line_1based, utf16_col_0based)
    };

    let text_preceding = if let Some(overlay) = overlay_opt {
        let byte_pos = overlay.line_char_col_to_byte(line_1based, col_1based);
        let start_byte = byte_pos.saturating_sub(8192);
        safe_slice(&overlay.text, start_byte, byte_pos).to_string()
    } else if let Ok(content) = std::fs::read_to_string(&file) {
        let mut byte_pos = 0;
        for (idx, line) in content.lines().enumerate() {
            if idx < line_0based as usize {
                byte_pos += line.len() + 1;
            } else if idx == line_0based as usize {
                let col_idx = col_1based.saturating_sub(1) as usize;
                let col_bytes = line.chars().take(col_idx).map(|c| c.len_utf8()).sum::<usize>();
                byte_pos += col_bytes;
                break;
            }
        }
        let start_byte = byte_pos.saturating_sub(8192);
        safe_slice(&content, start_byte, byte_pos).to_string()
    } else {
        return Ok(Value::Null);
    };

    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut angle_depth = 0usize;
    let mut active_param = 0usize;
    let mut found_call: Option<(usize, usize, usize, bool, bool)> = None;

    let chars: Vec<char> = text_preceding.chars().collect();
    for (i, &c) in chars.iter().enumerate().rev() {
        match c {
            ')' => paren_depth += 1,
            '(' => {
                if paren_depth > 0 {
                    paren_depth -= 1;
                } else if bracket_depth == 0 && brace_depth == 0 {
                    if let Some((ns, ne, is_macro)) = extract_callee_before_delim(&chars, i) {
                        found_call = Some((i, ns, ne, false, is_macro));
                        break;
                    }
                    active_param = 0;
                    angle_depth = 0;
                }
            }
            ']' => bracket_depth += 1,
            '[' => {
                if bracket_depth > 0 {
                    bracket_depth -= 1;
                } else if paren_depth == 0 && brace_depth == 0 {
                    active_param = 0;
                    angle_depth = 0;
                }
            }
            '}' => brace_depth += 1,
            '{' => {
                if brace_depth > 0 {
                    brace_depth -= 1;
                } else if paren_depth == 0 && bracket_depth == 0 {
                    if let Some((ns, ne, false)) = extract_callee_before_delim(&chars, i) {
                        found_call = Some((i, ns, ne, true, false));
                    }
                    break;
                } else {
                    break;
                }
            }
            '>' => angle_depth += 1,
            '<' => {
                angle_depth = angle_depth.saturating_sub(1);
            }
            ',' if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 && angle_depth == 0 => {
                active_param += 1;
            }
            _ => {}
        }
    }

    let Some((_call_start, name_start, name_end, is_brace_literal, is_macro)) = found_call else {
        return Ok(Value::Null);
    };

    // An item's own parameter list or body (`fn total(&self, …)`, `impl<T> Trait for S<T> {`) or an enum variant's
    // fields is no call: rust-analyzer shows no signature there (in Zed, one appeared on a declaration).
    if !is_macro && opens_declaration(&chars, name_start) || is_brace_literal && opens_body(&chars, name_start) {
        return Ok(Value::Null);
    }

    let callee_name = raw_names::of_token(&chars[name_start..name_end].iter().collect::<String>()).to_string();
    let mut qual_end = name_start;
    while qual_end > 0 && chars[qual_end - 1].is_whitespace() {
        qual_end -= 1;
    }
    let is_colon_call = qual_end >= 2 && chars[qual_end - 1] == ':' && chars[qual_end - 2] == ':';
    let is_dot_call = !is_brace_literal && qual_end >= 1 && chars[qual_end - 1] == '.';

    let mut sig_opt = None;
    // The callee's declaration, when found: its source gives the parameter names and the docs.
    let mut decl_def: Option<ridx_format::ResolvedDefinition<'_>> = None;
    // The buffer that declares it with unsaved text, and the line there.
    let mut buffer_decl: Option<(&DocumentOverlay, u32)> = None;
    // Whether the callee's path was resolved: then no other function of its name is meant.
    let mut is_known = false;

    if is_macro && matches!(callee_name.as_str(), "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne") {
        sig_opt = Some(format!("fn {callee_name}(left, right)"));
    }

    // 1. Try resolving exact call-site definition from compiled index
    if sig_opt.is_none() {
        if let Some(ws) = workspace {
            let newlines_between = chars[name_start..].iter().filter(|&&c| c == '\n').count() as u32;
            let callee_line_1based = line_1based.saturating_sub(newlines_between);
            let last_nl = chars[..name_start].iter().rposition(|&c| c == '\n');
            let callee_col_1based = if let Some(nl_pos) = last_nl {
                (name_start - nl_pos) as u32
            } else {
                let chars_from_cursor = chars.len() - name_start;
                col_1based.saturating_sub(chars_from_cursor as u32)
            };

            // The line the index compiled: a line of an edited buffer that it did not has no call there.
            let compiled = match overlay_opt.filter(|o| o.is_dirty()) {
                Some(o) if o.imports_changed_at(callee_line_1based, callee_col_1based) => None,
                Some(o) => o.map_live_to_compiled(callee_line_1based, callee_col_1based),
                None => Some((callee_line_1based, callee_col_1based)),
            };
            for (line, col) in compiled.into_iter().flat_map(|(l, c)| [(l, c), (l, c.saturating_add(1))]) {
                if let Some(def) = ws.find_definition_at(&file, line, col) {
                    if def.name == callee_name {
                        sig_opt = format_resolved_def_sig(&as_of_now(workspace, &def, Some(overlay_mgr)), &callee_name, is_brace_literal, ws, overlay_mgr, conv);
                        if sig_opt.is_some() {
                            decl_def = Some(def);
                            break;
                        }
                    }
                }
            }
            // The path of a call in unsaved text, or of a function that unsaved text declares.
            let by_path = sig_opt.is_none() && !is_dot_call;
            if let Some(found) = by_path.then(|| UnsavedName::at(ws, overlay_mgr, conv, &file, callee_line_1based, callee_col_1based)).flatten() {
                is_known = true;
                if let Some((buffer, file, at)) =
                    found.place.as_ref().filter(|p| p.live).and_then(|p| Some((overlay_mgr.get(p.file.to_str()?)?, p.file.to_str()?, (p.line, p.col))))
                {
                    if !is_brace_literal {
                        sig_opt = super::fn_params::signature_in(&buffer.text, at.0, &callee_name);
                        buffer_decl = sig_opt.is_some().then_some((buffer, at.0));
                    }
                    let mut of_item = || {
                        super::open_item::with_item(ws, overlay_mgr, conv, file, at, |item, conv| {
                            format_resolved_def_sig(item, &callee_name, is_brace_literal, ws, overlay_mgr, conv)
                        })
                    };
                    sig_opt = sig_opt.or_else(&mut of_item);
                }
                if let Some(def) = found.def {
                    let now = as_of_now(workspace, &def, Some(overlay_mgr));
                    sig_opt = sig_opt.or_else(|| format_resolved_def_sig(&now, &callee_name, is_brace_literal, ws, overlay_mgr, conv));
                    decl_def = Some(def);
                }
            }
        }
    }

    // 2. Check for qualified call (e.g. ExternalCoreService::new or receiver.method)
    if sig_opt.is_none() && (is_colon_call || is_dot_call) {
        let qual_sep_len = if is_colon_call { 2 } else { 1 };
        let mut qual_tok_end = qual_end - qual_sep_len;
        while qual_tok_end > 0 && chars[qual_tok_end - 1].is_whitespace() {
            qual_tok_end -= 1;
        }
        let before: String = chars[..qual_tok_end].iter().collect();
        if let Some(qualifier) = raw_names::path_before(&before, before.len()).map(raw_names::plain) {
            if let Some(ws) = workspace {
                let owner = ws.resolve_qualifier(&file, &qualifier).or_else(|| ws.find_definition_by_path(&qualifier));
                let krate = owner.as_ref().and_then(|d| ws.readers().get(d.reader_idx?)).map_or("", |r| r.crate_name());
                let owner_path = owner.as_ref().map_or(qualifier.as_ref().into(), |d| item_path::full(d.path, krate));
                let method_path = format!("{owner_path}::{callee_name}");
                if let Some(method_def) = ws.find_definition_by_path(&method_path) {
                    sig_opt = format_resolved_def_sig(&as_of_now(workspace, &method_def, Some(overlay_mgr)), &callee_name, is_brace_literal, ws, overlay_mgr, conv);
                    decl_def = Some(method_def);
                }
            }
        }
    }

    // 2b. A method of a receiver the index has no call for (code just written): the receiver's inferred type names it,
    // as the completion list after `receiver.` does.
    let mut live_decl: Option<crate::live::LiveLocation> = None;
    if sig_opt.is_none() && is_dot_call && !is_macro {
        if let Some(ws) = workspace {
            let newlines_after = chars[name_end..].iter().filter(|&&c| c == '\n').count() as u32;
            let end_line = line_1based.saturating_sub(newlines_after);
            let end_col = match chars[..name_end].iter().rposition(|&c| c == '\n') {
                Some(nl) => (name_end - nl) as u32,
                None => col_1based.saturating_sub((chars.len() - name_end) as u32),
            };
            if let Some(off) = crate::lsp::navigation::byte_offset_from_conv_or_overlay(&file, end_line, end_col, overlay_mgr, conv) {
                let db = crate::lsp::navigation::live_db_for(ws);
                let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
                let found = db.dot_completion(ws, &file, off, Some(overlay_mgr)).cands.into_iter();
                let found = found.into_iter().find(|c| c.label == norm_ident(&callee_name) && matches!(c.kind, DefKind::Fn | DefKind::AssocFn));
                if let Some(c) = found {
                    sig_opt = c.detail.as_deref().map(|d| format_signature(&callee_name, d));
                    live_decl = c.def_location;
                }
            }
        }
    }

    // 3. Fallback to overlay symbols
    if sig_opt.is_none() && !is_known && !is_brace_literal {
        if let Some(overlay) = overlay_opt {
            for s in &overlay.symbols {
                if s.name == callee_name && s.kind == DefKind::Fn {
                    if let Some(ref sig) = s.signature {
                        sig_opt = Some(format_signature(&callee_name, sig));
                        buffer_decl = Some((overlay, overlay.text[..s.decl_start_byte.min(overlay.text.len())].matches('\n').count() as u32 + 1));
                        break;
                    }
                }
            }
        }
    }

    // 4. Fallback to workspace symbol search. Not for a function of a type or a value: another one of its name is not meant.
    if sig_opt.is_none() && !is_known && !is_colon_call && !is_dot_call {
        if let Some(ws) = workspace {
            for s in ws.search_symbols(&callee_name) {
                if s.name != callee_name {
                    continue;
                }
                if is_brace_literal {
                    if matches!(s.kind, DefKind::Struct | DefKind::Variant | DefKind::Union) {
                        sig_opt = Some(format!("struct {callee_name} {{ }}"));
                        break;
                    }
                } else if matches!(s.kind, DefKind::Fn | DefKind::AssocFn | DefKind::Variant | DefKind::VariantCtor | DefKind::StructCtor) {
                    if let Some(sig) = s.signature {
                        let clean = sig.strip_prefix("variant ").unwrap_or(sig);
                        sig_opt = Some(if matches!(s.kind, DefKind::Variant | DefKind::VariantCtor) {
                            if clean.contains('(') {
                                format!("enum {clean}")
                            } else {
                                format!("enum {clean}(_)")
                            }
                        } else {
                            format_signature(&callee_name, sig)
                        });
                        if matches!(s.kind, DefKind::Fn | DefKind::AssocFn) {
                            decl_def = ws.find_definition_by_path(&item_path::full(s.path, s.crate_name));
                        }
                        break;
                    }
                }
            }
        }
    }

    let Some(mut sig) = sig_opt else {
        return Ok(Value::Null);
    };

    // As rust-analyzer labels it: the declaration's own parameters (names included), with its docs.
    let mut documentation = None;
    if let (Some(loc), Some(ws)) = (live_decl.as_ref(), workspace) {
        let file = loc.file.to_str().unwrap_or("");
        // Declared in changed text: at its own lines, which are not those of the index.
        buffer_decl = overlay_mgr.get(file).filter(|_| loc.live).map(|o| (o, loc.line));
        let compiled = buffer_decl.map_or(Some((loc.line, loc.col)), |(o, _)| o.map_live_to_compiled(loc.line, loc.col));
        decl_def = compiled.and_then(|(line, col)| ws.find_definition_at(file, line, col)).filter(|d| d.name.rsplit("::").next() == Some(callee_name.as_str()));
        if decl_def.is_none() && buffer_decl.is_none() {
            let on_disk = crate::lsp::navigation::type_definition_parse::on_disk(loc.file.clone());
            if let Some(source_sig) = std::fs::read_to_string(on_disk).ok().and_then(|t| super::fn_params::signature_in(&t, loc.line, &callee_name)) {
                sig = source_sig;
            }
        }
    }
    if !is_brace_literal {
        if let Some(d) = decl_def.as_ref().filter(|d| matches!(d.kind, DefKind::Fn | DefKind::AssocFn)) {
            let name = d.name.rsplit("::").next().unwrap_or(d.name);
            let now = as_of_now(workspace, d, Some(overlay_mgr));
            let is_there = now.start_line > 0;
            let decl_file = super::hover_render::def_file(d);
            // Of an open file with unsaved text the buffer says what the parameters are.
            buffer_decl = buffer_decl.or_else(|| Some((overlay_mgr.get(decl_file.to_str()?).filter(|o| is_there && o.is_dirty())?, now.start_line)));
            let on_disk = || std::fs::read_to_string(&decl_file).ok().and_then(|t| super::fn_params::signature_in(&t, now.start_line, name));
            if let Some(source_sig) = (is_there && buffer_decl.is_none()).then(on_disk).flatten() {
                sig = source_sig;
            }
            documentation = super::hover_enrich::extract_source_doc_comment(&now, workspace, Some(overlay_mgr), conv, Some(&file));
        }
        if let Some(source_sig) = buffer_decl.and_then(|(buffer, line)| super::fn_params::signature_in(&buffer.text, line, &callee_name)) {
            sig = source_sig;
        }
    }

    let parameters = extract_parameters_from_sig(&sig, is_dot_call);
    let mut signature = json!({ "label": sig, "parameters": parameters });
    if let Some(doc) = documentation {
        signature["documentation"] = json!({ "kind": "markdown", "value": doc });
    }

    Ok(json!({
        "signatures": [signature],
        "activeSignature": 0,
        "activeParameter": active_param
    }))
}
