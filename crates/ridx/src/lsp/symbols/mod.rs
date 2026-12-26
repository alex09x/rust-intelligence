/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! LSP symbol handlers: document symbols, multi-root workspace symbols, and symbol resolution.

pub mod disk_cache;
pub mod document_symbol;
pub(crate) mod document_symbol_tree;

pub use document_symbol::handle_document_symbol;

use super::protocol::{lsp_symbol_kind, path_to_uri, PositionConverter};
use ridx_format::WorkspaceIndex;
use serde_json::{json, Value};

pub fn handle_workspace_symbol<'a>(msg: &Value, workspaces: impl Iterator<Item = &'a WorkspaceIndex>, conv: &mut PositionConverter) -> Value {
    let query = msg["params"]["query"].as_str().unwrap_or("");
    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for ws in workspaces {
        // rust-analyzer's default `workspace.symbol.search.limit`.
        let symbols = ws.search_workspace_symbols(query, WORKSPACE_SYMBOL_LIMIT);
        let crates: std::collections::HashSet<String> = ws.readers().iter().map(|r| r.crate_name().replace('-', "_")).collect();
        for s in symbols {
            // A local binding or a parameter is no symbol of the workspace, as rust-analyzer lists none (issue #47: a
            // `let` of a method came back as a member of its type).
            if s.kind == ridx_format::DefKind::Local {
                continue;
            }
            let resolved_path = s.resolved_path();
            let path_str = resolved_path.to_str().unwrap_or(s.file);
            // The column is part of the key: two items of one name may share a line (`mod a { fn f() {} } mod b { fn
            // f() {} }`, issue #47).
            let dedupe_key = (s.name.to_string(), path_str.to_string(), s.span.start_line(), s.span.start_col());
            if !seen.insert(dedupe_key) {
                continue;
            }

            let uri = path_to_uri(path_str);
            let need_utf16_conv = !s.name.is_ascii() || s.span.start_line() <= 2;
            let start_char = if need_utf16_conv { conv.char_col_to_utf16_col(path_str, s.span.start_line(), s.span.start_col()) } else { s.span.start_col().saturating_sub(1) };
            let end_char = if need_utf16_conv { conv.char_col_to_utf16_col(path_str, s.span.end_line(), s.span.end_col()) } else { s.span.end_col().saturating_sub(1) };
            // A crate root, listed under the crate's name or its Cargo target's dashed name (`search-stdin`).
            let crate_root = s.kind == ridx_format::DefKind::Mod && s.path == s.name && (s.name == s.crate_name || s.name.replace('-', "_") == s.crate_name);
            results.push(json!({
                // rust-analyzer lists a raw identifier by its name (`async` for `r#async`).
                "name": s.name.strip_prefix("r#").unwrap_or(s.name),
                "kind": workspace_symbol_kind(s.kind, crate_root),
                "location": {
                    "uri": uri,
                    "range": {
                        "start": { "line": s.span.start_line().saturating_sub(1), "character": start_char },
                        "end": { "line": s.span.end_line().saturating_sub(1), "character": end_char }
                    }
                },
                "containerName": container_name(s.path, s.crate_name, crate_root),
                "containerPath": container_path(s.path, s.crate_name, crate_root, |c| crates.contains(c))
            }));

            if results.len() >= WORKSPACE_SYMBOL_LIMIT {
                break;
            }
        }
        if results.len() >= WORKSPACE_SYMBOL_LIMIT {
            break;
        }
    }

    json!(results)
}

pub(in crate::lsp) const WORKSPACE_SYMBOL_LIMIT: usize = 128;

/// An item of a text that is not indexed, as the search lists it. `path`: that in the crate `krate`, with or without its name.
pub(in crate::lsp) fn symbol_item((name, kind): (&str, ridx_format::DefKind), (krate, path): (&str, &str), uri: &str, range: Value) -> Value {
    json!({
        "name": name,
        "kind": workspace_symbol_kind(kind, false),
        "location": { "uri": uri, "range": range },
        "containerName": container_name(path, krate, false),
        "containerPath": container_path(path, krate, false, |_| false)
    })
}

/// The LSP kind rust-analyzer's symbol index gives an item: associated functions are functions, associated types
/// are type aliases (`TypeParameter`), statics are constants, and a crate's root module is a package.
fn workspace_symbol_kind(kind: ridx_format::DefKind, crate_root: bool) -> u32 {
    use ridx_format::DefKind;
    match kind {
        DefKind::AssocFn => 12,
        DefKind::AssocTy => 26,
        DefKind::Static => 14,
        DefKind::Mod if crate_root => 4,
        k => lsp_symbol_kind(k),
    }
}

/// What holds the symbol at `path` (`a::b::Item`: `b`), as rust-analyzer names it: the module, type or trait it is
/// declared in, and for an item of a crate root its crate (prod-code, m=20226: `Config` of crate `smoke` had none).
/// A method of a generic impl is recorded under the impl's generic list (`mpsc::Receiver::<T>::recv_many`): its
/// container is the type, `Receiver`, not `<T>` (prod-code, m=23269); of a trait impl (`<Foo as Bar>::f`), `Foo`.
pub(crate) fn container_name<'s>(path: &'s str, crate_name: &'s str, crate_root: bool) -> std::borrow::Cow<'s, str> {
    use ridx_format::navigation::{path_segments, path_without_generics, qualified_self_type};
    use std::borrow::Cow;
    let segments = path_segments(path);
    let Some((_, holders)) = segments.split_last() else { return Cow::Borrowed(crate_name) };
    for seg in holders.iter().rev() {
        let seg = seg.trim();
        if seg.starts_with('<') {
            // `<Foo as Bar>`: the type; `<T>`, a generic list only: the segment before it.
            if let Some(ty) = qualified_self_type(seg) {
                let ty = path_without_generics(ty).into_owned();
                return Cow::Owned(ty.rsplit("::").next().unwrap_or(&ty).to_string());
            }
            continue;
        }
        return Cow::Borrowed(seg.split('<').next().unwrap_or(seg));
    }
    // An item of a crate root: its crate, unless it is the root itself.
    Cow::Borrowed(if crate_root && holders.is_empty() { "" } else { crate_name })
}

/// The full path of what holds the symbol at `path` (`krate::pricing::fallback` for `krate::pricing::fallback::cap`,
/// the module a `#[path]` or inline module declares included), for a client telling `b::name` from `nested::b::name`
/// (prod-code, issue #47); `containerName` keeps rust-analyzer's last name. An item of an impl is held by its type
/// (`krate::m::Foo` for `<krate::m::Foo as Tr>::f` and `krate::m::Foo::<T>::f`); an item of a crate root, by its crate;
/// a crate root, by nothing.
pub(crate) fn container_path(path: &str, crate_name: &str, crate_root: bool, is_crate: impl Fn(&str) -> bool) -> String {
    use ridx_format::navigation::{path_segments, path_without_generics, qualified_self_type};
    let segments = path_segments(path);
    let Some((_, holders)) = segments.split_last() else { return crate_name.to_string() };
    let mut out: Vec<String> = Vec::new();
    // Whether the holder is an impl's type, which may name another crate's (`alloc::vec::Vec`); a module path of the
    // crate never does, though a module may share a crate's name (ocr review of 34f2560d).
    let mut impl_type = false;
    for seg in holders {
        let seg = seg.trim();
        if seg.starts_with('<') {
            // `<Foo as Bar>`: the type's own full path; `<T>`, a generic list only: nothing.
            if let Some(ty) = qualified_self_type(seg) {
                out = vec![path_without_generics(ty).into_owned()];
                impl_type = true;
            }
            continue;
        }
        out.push(seg.split('<').next().unwrap_or(seg).to_string());
    }
    if out.is_empty() {
        return if crate_root { String::new() } else { crate_name.to_string() };
    }
    let joined = out.join("::");
    // The index keeps a workspace crate's paths relative to it (`pricing::fallback::cap`): its crate first, as
    // `ridx/modulePath` gives a module. A path that starts with a crate already (an impl's type from another crate,
    // `alloc::vec::Vec`) is kept.
    let krate = crate_name.replace('-', "_");
    let first = joined.trim_start_matches("::").split("::").next().unwrap_or("");
    if first == krate || first == "crate" || krate.is_empty() || (impl_type && is_crate(first)) {
        joined.replacen("crate::", &format!("{krate}::"), usize::from(first == "crate" && !krate.is_empty()))
    } else {
        format!("{krate}::{joined}")
    }
}

pub fn handle_workspace_symbol_resolve<'a>(msg: &Value, workspaces: impl Iterator<Item = &'a WorkspaceIndex>, conv: &mut PositionConverter) -> Value {
    let mut item = msg.get("params").cloned().unwrap_or(Value::Null);
    if item.is_null() {
        return Value::Null;
    }

    // If location is missing or explicitly null, resolve it and populate containerName
    if item.get("location").is_none_or(Value::is_null) {
        let name = item.get("name").and_then(|n| n.as_str()).unwrap_or("");
        for ws in workspaces {
            let symbols = ws.search_symbols(name);
            if let Some(s) = symbols.into_iter().find(|sym| sym.name == name) {
                let resolved_path = s.resolved_path();
                let path_str = resolved_path.to_str().unwrap_or(s.file);
                let uri = path_to_uri(path_str);
                let start_char = conv.char_col_to_utf16_col(path_str, s.span.start_line(), s.span.start_col());
                let end_char = conv.char_col_to_utf16_col(path_str, s.span.end_line(), s.span.end_col());
                item["location"] = json!({
                    "uri": uri,
                    "range": {
                        "start": { "line": s.span.start_line().saturating_sub(1), "character": start_char },
                        "end": { "line": s.span.end_line().saturating_sub(1), "character": end_char }
                    }
                });
                // A crate root as the search tells one: named as its crate or target, not any top-level module (review of
                // 465e02ad).
                let crate_root = s.kind == ridx_format::DefKind::Mod && s.path == s.name && (s.name == s.crate_name || s.name.replace('-', "_") == s.crate_name);
                item["containerName"] = json!(container_name(s.path, s.crate_name, crate_root));
                item["containerPath"] = json!(container_path(s.path, s.crate_name, crate_root, |c| ws.readers().iter().any(|r| r.crate_name().replace('-', "_") == c)));
                break;
            }
        }
    }

    item
}

#[cfg(test)]
pub mod tests;
