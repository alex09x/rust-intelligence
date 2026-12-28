/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! LSP navigation handlers: definition, declaration, type definition, and implementation.

mod conditional_lets;
mod cursor_literal;
pub mod declaration;
pub(crate) mod declared;
pub(crate) mod doc_link;
pub(in crate::lsp) mod generic_params;
mod highlight_ext;
pub(in crate::lsp) mod impl_line;
pub(crate) mod inactive;
mod module_file;
mod overlay_definition;
pub(crate) mod place;
pub(crate) mod primitive;
pub mod references;
mod symbol_place;
pub(crate) mod syntactic;
pub mod type_definition;
mod type_definition_index;
mod type_definition_live;
mod type_definition_lookup;
pub(crate) mod type_definition_parse;
mod type_definition_qual;
mod type_definition_self;
mod type_definition_walk;
pub(crate) mod unbuilt;
pub(crate) mod unsaved_name;
pub(in crate::lsp) mod variable;

#[cfg(test)]
pub mod tests;

pub use declaration::handle_declaration;
pub use references::*;
pub use type_definition::handle_type_definition;
pub(crate) use type_definition_live::{byte_offset_at, byte_offset_from_conv_or_overlay, clear_live_db_cache, live_db_for, SharedLiveDb};

use crate::lsp::protocol::{path_to_uri, uri_to_path, PositionConverter};
use crate::overlay::OverlayManager;
use impl_line::{is_head_position, is_impl_header};
use ridx_format::{DefKind, ResolvedDefinition, WorkspaceIndex};
use serde_json::{json, Value};

pub fn handle_definition(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Value {
    let asked = place_asked(msg, overlay_mgr, conv);
    if let Some((ws, linked)) = workspace.and_then(|ws| Some((ws, doc_link::at(ws, overlay_mgr, conv, (&asked.0, asked.1, asked.2))?))) {
        return linked.and_then(|linked| linked.location(ws, overlay_mgr, conv)).unwrap_or(Value::Null);
    }
    let found = definition_at(msg, workspace, overlay_mgr, conv);
    symbol_place::with_shorthand_field(found, msg, workspace, overlay_mgr, conv)
}

/// The file that a request is about, and the 1-based line and character column.
fn place_asked(msg: &Value, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> (String, u32, u32) {
    let file = uri_to_path(msg["params"]["textDocument"]["uri"].as_str().unwrap_or(""));
    let number = |key: &str| msg["params"]["position"][key].as_u64().unwrap_or(0) as u32;
    let line = number("line") + 1;
    let col = match overlay_mgr.get(&file) {
        Some(open) => open.utf16_col_to_char_col(line, number("character")),
        None => conv.utf16_col_to_char_col(&file, line, number("character")),
    };
    (file, line, col)
}

fn definition_at(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Value {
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

    // 0. What the syntax answers: control-flow keywords, labels, lifetimes, `mod foo;`, macro calls. The macro may be in
    // another open file, so it gets all the buffers.
    if let Some(v) = syntactic::answer(&file, overlay_mgr, line_0based, utf16_col_0based, workspace, conv) {
        return v;
    }

    // 1. Overlay definition. An item it finds by name yields to the index when the buffer is the indexed text: it
    // took `type T1` for the `const T1` a `match` pattern names. A local stays the buffer's: the compiler's span of
    // `let mut x` starts at `mut`, and a `for` pattern lies in the loop's desugaring.
    let clean = overlay_opt.is_none_or(|o| !o.is_dirty());
    let indexed = || clean && workspace.is_some_and(|ws| ws.find_definition_at(&file, line_1based, col_1based).is_some());
    let in_text = overlay_mgr.find_definition_at(&file, line_1based, col_1based);
    let (is_variable, is_item) = (in_text.as_ref().is_some_and(|def| def.kind == DefKind::Local), in_text.as_ref().is_some_and(|def| def.kind != DefKind::Local));
    // The index has the items of a library, and not what the names in its code are. In new text an item of the same name can be another one.
    let is_of_library = || workspace.is_some_and(|ws| crate::lsp::closed_files::is_of_library(ws, &file));
    if (is_item && !clean) || (!is_variable && is_of_library()) {
        if let Some(found) = overlay_definition::lookup(workspace, overlay_mgr, conv, &file, line_1based, col_1based) {
            return found;
        }
    }
    if let Some(def) = in_text.filter(|d| d.kind == DefKind::Local || !indexed()) {
        let uri = path_to_uri(&def.file);
        let ov = overlay_opt.unwrap();
        let start_char = ov.char_col_to_utf16_col(def.start_line, def.start_col);
        let end_char = ov.char_col_to_utf16_col(def.end_line, def.end_col);
        return json!({
            "uri": uri,
            "range": {
                "start": { "line": def.start_line.saturating_sub(1), "character": start_char },
                "end": { "line": def.end_line.saturating_sub(1), "character": end_char }
            }
        });
    }

    // 2. Workspace definition
    if let Some(ws) = workspace {
        let (query_line, query_col) = if let Some(overlay) = overlay_opt.filter(|o| o.is_dirty()) {
            if overlay.imports_changed_at(line_1based, col_1based) {
                (0, 0)
            } else if let Some((cl, cc)) = overlay.map_live_to_compiled(line_1based, col_1based) {
                (cl, cc)
            } else {
                (0, 0)
            }
        } else {
            (line_1based, col_1based)
        };

        if query_line > 0 {
            if let Some(def) = ws.find_definition_at(&file, query_line, query_col) {
                let resolved_path = type_definition_parse::on_disk(def.resolved_path());
                // In another version of a crate that does not build here (an older one another dependency built): the
                // version this code uses answers, from its sources.
                if ws.workspace_root().is_some_and(|root| unbuilt::in_other_version(root, &resolved_path)) {
                    if let Some(v) = from_unbuilt(workspace, overlay_opt.map(|o| o.text.as_str()), &file, line_0based, col_1based) {
                        return v;
                    }
                }
                if let Some(v) = place::of_definition(ws, &def, overlay_mgr, conv) {
                    return v;
                }
                // A closed caller has no overlay lookup. Recover the name within the edited declaration line.
                if overlay_opt.is_none() && overlay_mgr.get(&resolved_path.to_string_lossy()).is_some_and(|doc| doc.is_dirty()) {
                    if let Some(v) = place::on_edited_line(ws, &def, overlay_mgr, conv) {
                        return v;
                    }
                }
            }
        }
    }

    // A binding the index did not resolve to a constant is its own definition, not an item of its name elsewhere
    // (`T1 => …` went to `trait T1`).
    if let Some(v) = overlay_opt.and_then(|o| syntactic::binding(&file, &o.text, line_0based, utf16_col_0based)) {
        // The index does not tell what `None` is in new text.
        let is_constant = !clean && overlay_opt.and_then(|o| o.get_ident_at(line_1based, col_1based)).is_some_and(|name| name.starts_with(char::is_uppercase));
        let ws = workspace.filter(|_| is_constant);
        return ws.and_then(|ws| unsaved_name::UnsavedName::at(ws, overlay_mgr, conv, &file, line_1based, col_1based)?.location(ws, overlay_mgr, conv)).unwrap_or(v);
    }
    // `Self` the index has no answer for: the type its `impl` names.
    let text = overlay_opt.map(|o| o.text.clone()).or_else(|| std::fs::read_to_string(&file).ok());
    if let Some(v) = text.and_then(|t| syntactic::self_type(&file, &t, line_0based, utf16_col_0based)) {
        return v;
    }

    if let Some(value) = overlay_definition::lookup(workspace, overlay_mgr, conv, &file, line_1based, col_1based) {
        return value;
    }

    // 4. A primitive type (`usize`): its documentation module in `core`, as in rust-analyzer.
    let line_text = overlay_opt.and_then(|o| o.text.lines().nth(line_0based as usize)).map(str::to_string).or_else(|| conv.get_line(&file, line_1based).map(str::to_string));
    line_text
        .and_then(|l| primitive::definition(&l, col_1based))
        // 5. A name from a crate that does not build here, as its sources define it.
        .or_else(|| from_unbuilt(workspace, overlay_opt.map(|o| o.text.as_str()), &file, line_0based, col_1based))
        // 6. A name in code this platform does not compile, from the workspace files no unit compiles.
        .or_else(|| from_inactive(workspace, overlay_opt.map(|o| o.text.as_str()), &file, line_0based, col_1based))
        .unwrap_or(Value::Null)
}

/// The definition of the name at the cursor in code under a `cfg` this platform does not meet (see `inactive`).
fn from_inactive(workspace: Option<&WorkspaceIndex>, overlay_text: Option<&str>, file: &str, line_0based: u32, col_1based: u32) -> Option<Value> {
    let ws = workspace?;
    let text = overlay_text.map(str::to_string).or_else(|| std::fs::read_to_string(file).ok())?;
    let (root, variant, path, line) = (ws.workspace_root()?, ws.active_variant_id()?, std::path::Path::new(file), line_0based as usize);
    inactive::applies(root, variant, path, &text, line, col_1based)?;
    // Its own items first, then what compiled code defines (an import of it).
    inactive::definition(root, variant, path, &text, line, col_1based).or_else(|| inactive::from_index(ws, &text, line, col_1based))
}

/// The definition of the name at the cursor in the sources of the crates that stand in empty here (see `unbuilt`).
fn from_unbuilt(workspace: Option<&WorkspaceIndex>, overlay_text: Option<&str>, file: &str, line_0based: u32, col_1based: u32) -> Option<Value> {
    let root = workspace?.workspace_root()?;
    let text = overlay_text.map(str::to_string).or_else(|| std::fs::read_to_string(file).ok())?;
    unbuilt::definition(root, std::path::Path::new(file), &text, line_0based as usize, col_1based)
}

pub fn handle_implementation(msg: &Value, workspace: Option<&WorkspaceIndex>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Value {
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

    let Some(ws) = workspace else {
        return json!([]);
    };

    let is_dirty = overlay_opt.map(|o| o.is_dirty()).unwrap_or(false);
    if is_dirty {
        return json!([]);
    }

    let def = ws.find_definition_at(&file, line_1based, col_1based);
    def.map_or_else(|| json!([]), |def| implementations_of(ws, &def, overlay_mgr, conv))
}

/// What the index has for implementations of `def`.
pub(in crate::lsp) fn implementations_of(ws: &WorkspaceIndex, def: &ResolvedDefinition<'_>, overlay_mgr: &OverlayManager, conv: &mut PositionConverter) -> Value {
    let mut keyed = Vec::new();
    let mut impl_refs = ws.find_implementations(def, &def.resolved_path());
    if impl_refs.is_empty() && !ws.has_compiler_impl_defs() {
        for r in ws.find_references(def.path) {
            let is_impl = if r.kind == DefKind::Impl {
                true
            } else {
                let resolved_path = type_definition_parse::on_disk(r.resolved_path());
                let path_str = resolved_path.to_str().unwrap_or(r.file);
                if let Some(content) = conv.text_of(path_str) {
                    let line_text = content.lines().nth(r.span.start_line().saturating_sub(1) as usize).unwrap_or("");
                    is_impl_header(line_text) && is_head_position(line_text, r.span.start_col().saturating_sub(1) as usize)
                } else {
                    false
                }
            };
            if is_impl {
                impl_refs.push(r);
            }
        }
    }
    // The text each impl's file has where the index placed it: the open buffer's when it is the compiled text, else
    // the file as saved; a buffer edited since is not narrowed (review of 465e02ad: the disk was read under a session
    // index of the buffer).
    let mut texts: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
    for r in &impl_refs {
        let path = type_definition_parse::on_disk(r.resolved_path()).to_string_lossy().to_string();
        texts.entry(path.clone()).or_insert_with(|| match overlay_mgr.get(&path) {
            Some(o) if o.is_dirty() => None,
            Some(o) => Some(o.text.clone()),
            None => conv.text_of(&path),
        });
    }
    let trees: std::collections::HashMap<&str, ridx_syntax::SyntaxTree<'_>> = texts.iter().filter_map(|(p, t)| Some((p.as_str(), ridx_syntax::parse(t.as_deref()?)))).collect();
    for r in impl_refs {
        let resolved_path = type_definition_parse::on_disk(r.resolved_path());
        let path_str = resolved_path.to_str().unwrap_or(r.file);
        let uri = path_to_uri(path_str);
        let span = r.span;
        let mut start_line = span.start_line().saturating_sub(1);
        let mut end_line = span.end_line().saturating_sub(1);
        let mut start_char = conv.char_col_to_utf16_col(path_str, span.start_line(), span.start_col());
        let mut end_char = conv.char_col_to_utf16_col(path_str, span.end_line(), span.end_col());
        // An impl header is placed at its self type, as rust-analyzer does (prod-code, m=20226); a derive's impl
        // stays at the derive.
        if let Some((text, tree)) = texts.get(path_str).and_then(|t| t.as_deref()).zip(trees.get(path_str)) {
            let line_start = text.split_inclusive('\n').take(start_line as usize).map(str::len).sum::<usize>().min(text.len());
            let line = line_start..text[line_start..].find('\n').map_or(text.len(), |i| line_start + i);
            let start = line_start + text[line.clone()].chars().take(span.start_col().saturating_sub(1) as usize).map(char::len_utf8).sum::<usize>();
            if let Some(ty) = impl_line::self_type_range(tree, start, line) {
                let pos = |b: usize| {
                    let ls = text[..b].rfind('\n').map_or(0, |i| i + 1);
                    (text[..ls].matches('\n').count() as u32, text[ls..b].encode_utf16().count() as u32)
                };
                ((start_line, start_char), (end_line, end_char)) = (pos(ty.start), pos(ty.end));
            }
        }
        keyed.push((
            (uri.clone(), start_line, start_char, end_line, end_char),
            r.unit_key.unwrap_or(r.crate_name).to_string(),
            json!({
                "uri": uri,
                "range": {
                    "start": { "line": start_line, "character": start_char },
                    "end": { "line": end_line, "character": end_char }
                }
            }),
        ));
    }
    // The same impl found through several builds (units) of its crate is one implementation; several impls at one
    // place (a `#[derive(A, B)]`) are several, as rust-analyzer lists them: per place, as many as one unit holds.
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut results: Vec<Value> = Vec::new();
    let mut i = 0;
    while i < keyed.len() {
        let mut j = i;
        while j < keyed.len() && keyed[j].0 == keyed[i].0 {
            j += 1;
        }
        let group = &keyed[i..j];
        let mut per_unit: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for (_, unit, _) in group {
            *per_unit.entry(unit.as_str()).or_default() += 1;
        }
        let copies = per_unit.values().copied().max().unwrap_or(1);
        results.extend(std::iter::repeat_n(group[0].2.clone(), copies));
        i = j;
    }

    json!(results)
}
