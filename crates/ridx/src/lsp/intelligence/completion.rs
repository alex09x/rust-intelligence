/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! LSP completion intelligence handler.

use super::super::error::{LspError, LspResult};
use super::super::protocol::{lsp_completion_kind, uri_to_path, PositionConverter};
use super::completion_path::{after_dot, after_path, TypedAt};
use super::completion_scope::{seen_as, NamesInScope};
use super::completion_spelling::starts_with;
use super::completion_symbols::{add_symbols, Typed};
use super::completion_use::{name_in_use, InUse};
use crate::live::NameAt;
use crate::lsp::navigation::{byte_offset_at, live_db_for};
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, DefKind, WorkspaceIndex};
use ridx_syntax::sema_fn::norm_ident;
use serde_json::{json, Value};
use std::collections::HashSet;

pub use super::completion_response::handle_completion;

/// Whether an item of `kind` is marked with its declaration (for its call's arguments and its doc comment): any
/// item, not a local binding.
fn is_documented_kind(kind: DefKind) -> bool {
    !matches!(kind, DefKind::Local | DefKind::TyParam | DefKind::LifetimeParam | DefKind::ConstParam)
}

/// The document before line `line` (0-based), for the statement a name is typed in. Whole, not a window of it: a
/// window could start inside a comment or a string, and blanking them would then go wrong.
fn text_before_line(overlay: Option<&crate::overlay::DocumentOverlay>, file: &str, line: usize) -> String {
    let head = |text: &str, end: usize| text[..end.min(text.len())].to_string();
    match overlay {
        Some(o) => o.line_starts.get(line).map_or_else(String::new, |&s| head(&o.text, s)),
        None => super::scope_cache::get_or_parse_file_scopes(file, None).and_then(|s| s.line_starts.get(line).map(|&at| head(&s.text, at))).unwrap_or_default(),
    }
}

/// A completion list, and whether it has every member of a receiver whose type is known.
pub(super) struct CompletionList {
    pub response: Value,
    pub is_by_type: bool,
}

impl From<Value> for CompletionList {
    fn from(response: Value) -> Self {
        Self { response, is_by_type: false }
    }
}

pub(super) fn completion_list(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> LspResult<CompletionList> {
    let (uri, line_0based, utf16_col_0based) = crate::lsp::params::text_document_position(msg)?;
    let line_1based = line_0based + 1;

    let file = uri_to_path(uri);
    let overlay_opt = overlay_mgr.get(&file);
    let col_1based = if let Some(overlay) = overlay_opt {
        overlay.utf16_col_to_char_col(line_1based, utf16_col_0based)
    } else {
        conv.utf16_col_to_char_col(&file, line_1based, utf16_col_0based)
    };

    let mut items = Vec::new();
    let mut seen_names = HashSet::new();

    // Guard against out-of-bounds positions beyond end-of-file
    if let Some(overlay) = overlay_opt {
        if line_0based as usize >= overlay.line_starts.len() {
            return Ok(json!({
                "isIncomplete": false,
                "items": []
            })
            .into());
        }
    } else if let Some(scopes) = super::scope_cache::get_or_parse_file_scopes(&file, None) {
        if line_0based as usize >= scopes.line_starts.len() {
            return Ok(json!({
                "isIncomplete": false,
                "items": []
            })
            .into());
        }
    }

    // Extract line slice up to cursor
    let line_slice = if let Some(overlay) = overlay_opt {
        let idx = line_0based as usize;
        overlay.line_starts.get(idx).map_or_else(String::new, |&s| {
            let bp = overlay.line_char_col_to_byte(line_1based, col_1based);
            overlay.text[s..bp.min(overlay.text.len())].to_string()
        })
    } else if let Some(scopes) = super::scope_cache::get_or_parse_file_scopes(&file, None) {
        let line_idx = line_0based as usize;
        let line_start = scopes.line_starts.get(line_idx).copied().unwrap_or(0);
        let next_start = scopes.line_starts.get(line_idx + 1).copied().unwrap_or(scopes.text.len());
        let line = &scopes.text[line_start..next_start];
        line.chars().take(col_1based.saturating_sub(1) as usize).collect()
    } else {
        String::new()
    };

    // Determine prefix under/before cursor
    let (before_word, typed) = line_slice.split_at(raw_names::typed_start(&line_slice));
    let prefix = norm_ident(typed).to_string();

    let trimmed_before = before_word.trim_end();
    let on_disk = if overlay_opt.is_none() { super::scope_cache::get_or_parse_file_scopes(&file, None) } else { None };
    let text = overlay_opt.map(|o| o.text.as_str()).or(on_disk.as_ref().map(|s| &*s.text));
    let cursor_byte = text.and_then(|text| byte_offset_at(text, line_1based, col_1based)).unwrap_or(0) as usize;
    // A `use` and the statement with a type can start lines above.
    let before_name = format!("{}{before_word}", text_before_line(overlay_opt, &file, line_0based as usize));
    let code = crate::lsp::editing::action_parse::mask_comments_and_strings(&before_name);
    let in_use = name_in_use(&code, code.len());
    let nothing = || json!({ "isIncomplete": false, "items": [] }).into();
    let is_dot = trimmed_before.ends_with('.') && !trimmed_before.ends_with("..");
    if is_dot || trimmed_before.ends_with("::") || matches!(in_use, Some(InUse::After { .. })) {
        let Some(ws) = workspace else { return Ok(nothing()) };
        let typed = TypedAt {
            file: &file,
            overlay: overlay_opt,
            text,
            cursor_byte,
            line: line_1based,
            col: col_1based,
            line_slice: &line_slice,
            before: &before_name,
            code: &code,
            prefix: &prefix,
        };
        return Ok(if is_dot { after_dot(ws, &typed, trimmed_before, overlay_mgr, conv) } else { after_path(ws, &typed, trimmed_before, in_use.as_ref(), overlay_mgr, conv) });
    }
    if in_use == Some(InUse::Alias) {
        return Ok(nothing());
    }

    // Where a type is typed, the language's own types come first; where only a type can follow, no value is offered.
    let type_ctx = super::completion_builtin::type_context(&code);
    let type_position = type_ctx == super::completion_builtin::TypeContext::Certain;
    if type_ctx != super::completion_builtin::TypeContext::No {
        for item in super::completion_builtin::builtin_type_items(&prefix) {
            seen_names.insert(item["label"].as_str().unwrap_or_default().to_string());
            items.push(item);
        }
    }

    // The module level the name is typed at, as the engine resolves its names.
    let level = workspace.and_then(|ws| live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).module_level(ws, &file, cursor_byte as u32, Some(overlay_mgr)));
    let place = if in_use.is_some() { NameAt::StartOfUse } else { NameAt::Code };
    let scope = workspace.and_then(|ws| NamesInScope::at(ws, &file, (cursor_byte, place), overlay_mgr, &prefix));
    // What a path in a `use` can go on from, and a macro.
    let starts_a_use = |kind| matches!(kind, DefKind::Mod | DefKind::Enum | DefKind::Macro);

    // 1. Overlay symbols: ONLY in-scope symbols, excluding nested items from other scopes
    if let Some(overlay) = overlay_opt.filter(|_| in_use.is_none() || scope.is_none()) {
        // Find enclosing scopes containing cursor
        let active_scope_ids: HashSet<usize> = {
            let mut set = HashSet::new();
            for s in &overlay.scopes {
                if cursor_byte >= s.start_byte && cursor_byte <= s.end_byte {
                    set.insert(s.id);
                    let mut cur = s.parent;
                    while let Some(pid) = cur {
                        set.insert(pid);
                        cur = overlay.scopes.get(pid).and_then(|p| p.parent);
                    }
                }
            }
            set
        };

        // A name declared in an inline module (a `use` of `mod tests { … }`) is seen inside that module only. Those that a
        // module takes from the ones around it are in its scope.
        let mod_ranges = super::completion_import::inline_mod_ranges(&overlay.text);
        let modules_at = |at: usize| mod_ranges.iter().filter(move |&&(start, end)| start < at && at < end);
        let hidden_in_module = |at: usize| {
            let is_here = |range: &(usize, usize)| range.0 < cursor_byte && cursor_byte < range.1;
            !modules_at(at).all(is_here) || (scope.is_some() && modules_at(at).count() < modules_at(cursor_byte).count())
        };

        for s in &overlay.symbols {
            if s.name.contains("{closure") || s.name.contains("{block}") {
                continue;
            }
            if !starts_with(&s.name, &prefix) {
                continue;
            }
            if (type_position && super::completion_builtin::is_value_kind(s.kind)) || (in_use.is_some() && !starts_a_use(s.kind)) {
                continue;
            }
            // The scope has the macros that can be seen at the place.
            let is_macro = s.kind == DefKind::Macro;
            if is_macro && scope.is_some() {
                continue;
            }

            let is_above = s.decl_start_byte <= cursor_byte;
            let is_in_scope = !hidden_in_module(s.decl_start_byte) && ((s.scope_id == 0 && !is_macro) || (active_scope_ids.contains(&s.scope_id) && is_above));

            if is_in_scope && seen_names.insert(seen_as(norm_ident(&s.name), s.kind)) {
                let mut item = json!({
                    "label": s.name,
                    "kind": lsp_completion_kind(s.kind),
                    "detail": s.signature
                });
                if is_documented_kind(s.kind) {
                    let line = overlay.text[..s.decl_start_byte.min(overlay.text.len())].matches('\n').count() as u32 + 1;
                    super::completion_edits::mark_decl(&mut item, std::path::Path::new(&file), line);
                }
                items.push(item);
            }
        }
    }

    // 2. What the module has by its own items and its `use`s, then the items of the index
    let mut is_capped = false;
    if let Some(ws) = workspace {
        if let Some(scope) = &scope {
            items.extend(scope.items(type_position, overlay_mgr, &mut seen_names));
        }
        let typed = Typed { file: &file, text: text.unwrap_or(""), is_open: overlay_opt.is_some(), cursor_byte, prefix: &prefix, is_type: type_position };
        is_capped = in_use.is_none() && add_symbols(ws, &typed, level, scope.as_ref(), &mut seen_names, &mut items);
    }

    // The keywords the place of the name allows (`return`, `let`, `fn`, `dyn`, …), as rust-analyzer offers them. Not
    // in a number being typed.
    if let Some(text) = text.filter(|_| !prefix.starts_with(|c: char| c.is_ascii_digit())) {
        let path = std::path::Path::new(&file);
        items.extend(super::completion_keywords::keyword_items(text, cursor_byte, type_position, || super::package_roots::is_crate_root(workspace, path)));
    }

    // Among the names that come with an import, the standard library's first.
    let import_rank = |i: &Value| match i["labelDetails"]["detail"].as_str() {
        None => 0,
        Some(d) if d.trim_start_matches("(use ").trim_start_matches("::").starts_with("std::") => 1,
        Some(_) => 2,
    };
    items.sort_by_key(import_rank);
    // The editor orders equal matches by `sortText`: the same name by several paths lists the standard library's first.
    for item in items.iter_mut().filter(|i| i.get("sortText").is_none()) {
        let key = format!("{}{}", import_rank(item), norm_ident(item["label"].as_str().unwrap_or_default()));
        item["sortText"] = json!(key);
    }

    Ok(json!({
        "isIncomplete": is_capped,
        "items": items
    })
    .into())
}

pub fn handle_completion_resolve(msg: &Value, overlay_mgr: &OverlayManager) -> LspResult<Value> {
    let params = msg.get("params").ok_or_else(|| LspError::invalid_params("Missing params object"))?;
    if !params.is_object() {
        return Err(LspError::invalid_params("Params must be a CompletionItem object"));
    }

    let label = params.get("label").and_then(|l| l.as_str()).ok_or_else(|| LspError::invalid_params("CompletionItem must contain a label"))?;
    if label.is_empty() {
        return Err(LspError::invalid_params("CompletionItem label cannot be empty"));
    }

    let mut resolved = params.clone();
    if resolved.get("documentation").is_none() && !super::completion_docs::resolve_documentation(&mut resolved, overlay_mgr) {
        if let Some(detail) = resolved.get("detail").and_then(|d| d.as_str()) {
            resolved["documentation"] = json!({
                "kind": "markdown",
                "value": format!("```rust\n{detail}\n```")
            });
        } else if let Some(data) = resolved.get("data").and_then(|d| d.as_str()) {
            resolved["documentation"] = json!({
                "kind": "markdown",
                "value": data
            });
        }
    }
    Ok(resolved)
}
