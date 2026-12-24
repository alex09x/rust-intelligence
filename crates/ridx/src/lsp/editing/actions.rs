/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Code actions, quickfixes, and deferred action resolution.

use super::action_assists::{collect_decl_assists, is_decl_assist_data_kind, resolve_decl_assist};
use super::action_parse::{line_starts_of, utf16_pos_to_byte};
pub use super::atomic_write::{is_readonly_dependency, validate_workspace_edit};
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::protocol::uri_to_path;
use crate::overlay::OverlayManager;
use ridx_format::WorkspaceIndex;
use serde_json::{json, Value};
use std::path::Path;

pub fn handle_code_action(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager) -> LspResult<Value> {
    handle_code_action_with_options(msg, workspace, overlay_mgr, false)
}

pub fn handle_code_action_with_options(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, defer_edit: bool) -> LspResult<Value> {
    let params = msg.get("params").ok_or_else(|| LspError::invalid_params("Missing params object"))?;

    let uri = params["textDocument"]["uri"].as_str().ok_or_else(|| LspError::invalid_params("Missing textDocument.uri"))?;
    if uri.is_empty() {
        return Err(LspError::invalid_params("Empty textDocument.uri"));
    }

    let range = &params["range"];
    if !range.is_object() {
        return Err(LspError::invalid_params("Missing range object"));
    }

    let file = uri_to_path(uri);
    // A dependency's source is read-only: nothing to offer there, as rust-analyzer answers. (An error made Zed log one
    // on every cursor move in a std file opened by a jump.)
    if is_readonly_dependency(Path::new(&file), workspace) {
        return Ok(serde_json::json!([]));
    }

    let (doc_text, doc_version) =
        if let Some(overlay) = overlay_mgr.get(&file) { (overlay.text.clone(), overlay.client_version()) } else { (std::fs::read_to_string(&file).unwrap_or_default(), None) };

    let context = &params["context"];
    let only_kinds: Option<Vec<&str>> = context["only"].as_array().map(|arr| arr.iter().filter_map(|v| v.as_str()).collect());

    let matches_kind = |kind: &str| -> bool {
        match &only_kinds {
            None => true,
            Some(list) => list.iter().any(|k| kind.starts_with(*k) || *k == kind),
        }
    };

    let mut actions = Vec::new();

    if matches_kind("source.organizeImports") {
        if let Some((action, start_line, end_line)) = super::organize::organize_imports_action_with_bounds(&doc_text, uri, doc_version, true) {
            let cursor_line = range["start"]["line"].as_u64().map(|v| v as u32).unwrap_or(0);
            let in_scope = workspace.is_none() || only_kinds.is_some() || (cursor_line >= start_line && cursor_line <= end_line);
            if in_scope {
                validate_workspace_edit(&action["edit"], workspace)?;
                actions.push(action);
            }
        }
    }

    let is_range_empty = range["start"] == range["end"];
    if !is_range_empty && matches_kind("refactor.extract") {
        if let Some(action) = super::action_extract_variable::extract_variable_action(&doc_text, uri, range, doc_version, workspace, overlay_mgr) {
            validate_workspace_edit(&action["edit"], workspace)?;
            actions.push(action);
        }
        if let Some(ws) = workspace {
            let let_type = |offset: usize| super::action_explicit_type::let_type_at(&doc_text, uri, offset, ws, overlay_mgr);
            let std_only = super::assist_locals::std_only(ws, overlay_mgr, &file);
            if let Some(action) = super::action_extract_fn::extract_fn_action(&doc_text, uri, range, doc_version, &let_type, &std_only) {
                validate_workspace_edit(&action["edit"], workspace)?;
                actions.push(action);
            }
        }
    }

    if let Some(ws) = workspace {
        for assist in collect_decl_assists(&doc_text, uri, range, doc_version, ws, overlay_mgr, &matches_kind) {
            validate_workspace_edit(&assist["edit"], workspace)?;
            actions.push(assist);
        }
        if matches_kind("refactor.inline") {
            if let Some(action) = super::action_inline_macro::inline_macro_action(&doc_text, uri, range, doc_version, ws) {
                validate_workspace_edit(&action["edit"], workspace)?;
                actions.push(action);
            }
            if let Some(action) = super::action_inline_variable::inline_variable_action(&doc_text, uri, range, doc_version, &super::assist_locals::std_only(ws, overlay_mgr, &file))
            {
                validate_workspace_edit(&action["edit"], workspace)?;
                actions.push(action);
            }
        }
        if matches_kind("refactor.rewrite") {
            if let Some(action) = super::action_qualified_use::qualified_use_action(&doc_text, uri, range, doc_version, ws, overlay_mgr) {
                validate_workspace_edit(&action["edit"], workspace)?;
                actions.push(action);
            }
            if let Some(action) = super::action_explicit_type::explicit_type_action(&doc_text, uri, range, doc_version, ws, overlay_mgr) {
                validate_workspace_edit(&action["edit"], workspace)?;
                actions.push(action);
            }
            if let Some(action) = super::action_promote_const::promote_const_action(&doc_text, uri, range, doc_version, &super::assist_locals::std_only(ws, overlay_mgr, &file)) {
                validate_workspace_edit(&action["edit"], workspace)?;
                actions.push(action);
            }
            for action in super::action_wrap_return::wrap_return_actions(&doc_text, uri, range, doc_version, ws, overlay_mgr) {
                validate_workspace_edit(&action["edit"], workspace)?;
                actions.push(action);
            }
        }
    }

    if matches_kind("quickfix") {
        if let Some(diagnostics) = context["diagnostics"].as_array() {
            for diag in diagnostics {
                let code = diag["code"].as_str().unwrap_or("");
                let message = diag["message"].as_str().unwrap_or("");
                let diag_range = &diag["range"];

                if code == "unused_variable" || message.contains("unused variable") {
                    if let Some(var_name) = message.split('`').nth(1) {
                        let action = make_quickfix_action(uri, &format!("Prefix with underscore: `_{var_name}`"), diag_range, &format!("_{var_name}"), doc_version, diag);
                        validate_workspace_edit(&action["edit"], workspace)?;
                        actions.push(action);
                    }
                } else if code == "unused_mut" || message.contains("variable does not need to be mutable") {
                    // rustc's span is the whole `mut x`: the binding stays (review of a34d8100: `let  = 1;`).
                    if let Some(binding) = without_mut(&doc_text, diag_range) {
                        let action = make_quickfix_action(uri, "Remove unnecessary `mut`", diag_range, &binding, doc_version, diag);
                        validate_workspace_edit(&action["edit"], workspace)?;
                        actions.push(action);
                    }
                } else if let Some(ws) = workspace {
                    let at = &diag_range["start"];
                    let place = at["line"].as_u64().zip(at["character"].as_u64());
                    let cursor = place.and_then(|(line, col)| utf16_pos_to_byte(&doc_text, &line_starts_of(&doc_text), line as u32, col as u32)).unwrap_or(0);
                    for path in crate::lsp::intelligence::missing_name::imports_for(message, ws, overlay_mgr, &file, cursor) {
                        if let Some(action) = make_auto_import_action(uri, &doc_text, cursor, &path, doc_version, diag) {
                            validate_workspace_edit(&action["edit"], workspace)?;
                            actions.push(action);
                        }
                    }
                }
            }
        }
    }

    let content_hash = ridx_format::normalized_source_hash(doc_text.as_bytes());
    for action in &mut actions {
        let mut has_data = false;
        if let Some(data) = action.get_mut("data").and_then(|d| d.as_object_mut()) {
            data.insert("content_hash".to_string(), json!(content_hash));
            has_data = true;
        }
        if defer_edit && has_data {
            if let Some(obj) = action.as_object_mut() {
                obj.remove("edit");
            }
        }
    }
    // After the edits were deferred: an action given `data` here for its id keeps its edit.
    super::assist_ids::set_ids(&mut actions);

    Ok(json!(actions))
}

pub fn handle_code_action_resolve(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager) -> LspResult<Value> {
    let params = msg.get("params").ok_or_else(|| LspError::invalid_params("Missing params object"))?;

    if !params.is_object() {
        return Err(LspError::invalid_params("Params must be a CodeAction object"));
    }

    let _title = params.get("title").and_then(|t| t.as_str()).ok_or_else(|| LspError::invalid_params("CodeAction must contain a title"))?;

    if let Some(data) = params.get("data") {
        if let Some(uri) = data.get("uri").and_then(|u| u.as_str()) {
            let file = uri_to_path(uri);
            if let Some(version) = overlay_mgr.get(&file).and_then(|ov| ov.client_version()) {
                if let Some(expected_ver) = data.get("version").and_then(|v| v.as_i64()) {
                    if version as i64 != expected_ver {
                        return Err(LspError::content_modified(format!(
                            "Document '{uri}' was modified since code action was computed (version {} != expected {})",
                            version, expected_ver
                        )));
                    }
                }
            } else if let Some(expected_hash) = data.get("content_hash").and_then(|h| h.as_u64()) {
                let disk_bytes = std::fs::read(&file).unwrap_or_default();
                let current_hash = ridx_format::normalized_source_hash(&disk_bytes);
                if current_hash != expected_hash {
                    return Err(LspError::content_modified(format!("Document '{uri}' on disk was modified since code action was computed",)));
                }
            }
        }
    }

    if let Some(edit) = params.get("edit") {
        validate_workspace_edit(edit, workspace)?;
        return Ok(params.clone());
    }

    let Some(data) = params.get("data") else {
        return Ok(params.clone());
    };

    let uri = data.get("uri").and_then(|u| u.as_str()).ok_or_else(|| LspError::invalid_params("data missing uri"))?;

    let file = uri_to_path(uri);
    if is_readonly_dependency(Path::new(&file), workspace) {
        return Err(LspError::request_failed(format!("Cannot modify read-only external dependency: {file}")));
    }

    let (doc_text, live_ver) =
        if let Some(ov) = overlay_mgr.get(&file) { (ov.text.clone(), ov.client_version()) } else { (std::fs::read_to_string(&file).unwrap_or_default(), None) };

    let kind = data.get("kind").and_then(|k| k.as_str()).unwrap_or("");
    let mut resolved = params.clone();

    if kind == "source.organizeImports" {
        let action = super::organize::organize_imports_action(&doc_text, uri, live_ver).ok_or_else(|| LspError::request_failed("No imports to organize"))?;
        resolved["edit"] = action["edit"].clone();
    } else if kind == "refactor.extract" {
        let range = data.get("range").ok_or_else(|| LspError::invalid_params("data missing range"))?;
        let action = super::action_extract_variable::extract_variable_action(&doc_text, uri, range, live_ver, workspace, overlay_mgr)
            .ok_or_else(|| LspError::request_failed("Cannot extract variable at range"))?;
        resolved["edit"] = action["edit"].clone();
    } else if kind == "quickfix.auto_import" {
        let import_path = data.get("import_path").and_then(|p| p.as_str()).ok_or_else(|| LspError::invalid_params("data missing import_path"))?;
        let cursor = data.get("cursor").and_then(|at| at.as_u64()).unwrap_or(0) as usize;
        let action = make_auto_import_action(uri, &doc_text, cursor, import_path, live_ver, &Value::Null).ok_or_else(|| LspError::request_failed("No line for an import"))?;
        resolved["edit"] = action["edit"].clone();
    } else if kind == "quickfix" {
        let range = data.get("range").ok_or_else(|| LspError::invalid_params("data missing range"))?;
        let new_text = data.get("newText").and_then(|t| t.as_str()).unwrap_or("");
        let edit = json!({
            "range": range,
            "newText": new_text
        });
        let mut edit_obj = json!({ "changes": { uri: [edit.clone()] } });
        if let Some(ver) = live_ver {
            edit_obj["documentChanges"] = json!([{
                "textDocument": { "uri": uri, "version": ver },
                "edits": [edit]
            }]);
        }
        resolved["edit"] = edit_obj;
    } else if kind == super::action_inline_macro::KIND_INLINE_MACRO {
        let ws = workspace.ok_or_else(|| LspError::request_failed("Workspace index required to inline a macro"))?;
        let line0 = data["cursor"]["line"].as_u64().ok_or_else(|| LspError::invalid_params("data.cursor.line missing"))? as u32;
        let col = data["cursor"]["character"].as_u64().ok_or_else(|| LspError::invalid_params("data.cursor.character missing"))? as u32;
        resolved["edit"] =
            super::action_inline_macro::inline_macro_edit(&doc_text, uri, line0, col, live_ver, ws).ok_or_else(|| LspError::request_failed("Cannot inline the macro call"))?;
    } else if is_decl_assist_data_kind(kind) {
        resolved["edit"] = resolve_decl_assist(kind, data, &doc_text, uri, live_ver, workspace, overlay_mgr)?;
    } else {
        return Err(LspError::invalid_params(format!("Cannot resolve CodeAction with unknown data kind: '{kind}'")));
    }

    validate_workspace_edit(&resolved["edit"], workspace)?;
    Ok(resolved)
}

fn wrap_single_edit_action(uri: &str, title: &str, kind: &str, data: Value, edit: Value, doc_version: Option<i32>, diag: &Value) -> Value {
    let mut edit_obj = json!({ "changes": { uri: [edit.clone()] } });
    if let Some(ver) = doc_version {
        edit_obj["documentChanges"] = json!([{
            "textDocument": { "uri": uri, "version": ver },
            "edits": [edit]
        }]);
    }
    let mut action = json!({
        "title": title,
        "kind": kind,
        "isPreferred": true,
        "data": data,
        "edit": edit_obj,
    });
    if !diag.is_null() {
        action["diagnostics"] = json!([diag]);
    }
    action
}

/// The text of `range` (one line, LSP UTF-16 columns) in `doc` without its leading `mut` and the space after it:
/// `mut x` (rustc's span) gives `x`, `mut ` gives nothing to put back, `ref mut x` no fix (not a span of
/// `unused_mut`).
pub(crate) fn without_mut(doc: &str, range: &Value) -> Option<String> {
    let line = range["start"]["line"].as_u64()?;
    if range["end"]["line"].as_u64()? != line {
        return None;
    }
    let text = doc.lines().nth(line as usize)?;
    let byte_at = |utf16: u64| {
        let mut acc = 0u64;
        text.char_indices()
            .find(|(_, c)| {
                let reached = acc >= utf16;
                acc += c.len_utf16() as u64;
                reached
            })
            .map_or(text.len(), |(i, _)| i)
    };
    let span = text.get(byte_at(range["start"]["character"].as_u64()?)..byte_at(range["end"]["character"].as_u64()?))?;
    let rest = span.strip_prefix("mut")?;
    rest.starts_with(char::is_whitespace).then(|| rest.trim_start().to_string())
}

fn make_quickfix_action(uri: &str, title: &str, range: &Value, new_text: &str, doc_version: Option<i32>, diag: &Value) -> Value {
    let edit = json!({ "range": range, "newText": new_text });
    wrap_single_edit_action(
        uri,
        title,
        "quickfix",
        json!({
            "uri": uri,
            "version": doc_version,
            "kind": "quickfix",
            "range": range,
            "newText": new_text
        }),
        edit,
        doc_version,
        diag,
    )
}

/// The action that imports `import_path` into the module around byte `cursor` of `text`. `None` when that has no line for it.
fn make_auto_import_action(uri: &str, text: &str, cursor: usize, import_path: &str, doc_version: Option<i32>, diag: &Value) -> Option<Value> {
    let edit = crate::lsp::intelligence::use_place::UsePlace::at(text, cursor)?.edit(import_path);
    Some(wrap_single_edit_action(
        uri,
        &format!("Import `{import_path}`"),
        "quickfix",
        json!({
            "uri": uri,
            "version": doc_version,
            "kind": "quickfix.auto_import",
            "import_path": import_path,
            "cursor": cursor
        }),
        edit,
        doc_version,
        diag,
    ))
}
