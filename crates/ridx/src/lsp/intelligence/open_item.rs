/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An item that an open text declares otherwise than the index knows it, as a definition of the index is: with its path, and its place
//! in the text of now.

use super::hover_render::render_hover;
use crate::lsp::navigation::declared::declared_at;
use crate::lsp::navigation::unsaved_name::UnsavedName;
use crate::lsp::protocol::PositionConverter;
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
use ridx_syntax::parse;
use serde_json::{json, Value};
use std::ops::Range;

/// The hover of the item, the member of one, the field or the variant whose name is at the 1-based `line` and `col` of the open file
/// `file`.
pub(super) fn hover(ws: &WorkspaceIndex, overlays: &OverlayManager, conv: &mut PositionConverter, file: &str, line: u32, col: u32) -> Option<Value> {
    with_item(ws, overlays, conv, file, (line, col), |item, conv| {
        let text = render_hover(item, None, None, None, ws, Some(overlays), conv)?;
        Some(json!({ "contents": { "kind": "markdown", "value": text } }))
    })
}

/// What `answer` makes of the item whose name is at the 1-based line and column `at` of the open file `file`.
pub(super) fn with_item<R>(
    ws: &WorkspaceIndex,
    overlays: &OverlayManager,
    conv: &mut PositionConverter,
    file: &str,
    at: (u32, u32),
    answer: impl FnOnce(&ResolvedDefinition<'_>, &mut PositionConverter) -> Option<R>,
) -> Option<R> {
    let (kind, path) = path_of(ws, overlays, conv, file, at)?;
    let item = ResolvedDefinition {
        name: path.rsplit("::").next()?,
        path: &path,
        kind,
        signature: None,
        file,
        start_line: at.0,
        start_col: at.1,
        end_line: at.0,
        end_col: at.1,
        is_macro_expansion: false,
        is_reexport: false,
        source_root: None,
        unit_key: None,
        reader_idx: ws.reader_index_for_file(file),
    };
    answer(&item, conv)
}

/// What is declared at the 1-based line and column `at` of the open file `file`, and its path as the index would write it:
/// `app::shapes::Shape::Square`, `<app::shapes::Shape as core::clone::Clone>::clone`.
fn path_of(ws: &WorkspaceIndex, overlays: &OverlayManager, conv: &mut PositionConverter, file: &str, at: (u32, u32)) -> Option<(DefKind, String)> {
    // The source of a library is seldom open.
    let closed = if overlays.get(file).is_none() { Some(DocumentOverlay::parse_detached(conv.text_of(file)?)) } else { None };
    let document = overlays.get(file).or(closed.as_ref())?;
    let tree = parse(&document.text);
    let found = declared_at(&tree, document.line_char_col_to_byte(at.0, at.1))?;
    let mut named = |name: Range<usize>| {
        let (line, col) = document.byte_to_char_line_col(name.start);
        let path = match UnsavedName::at(ws, overlays, conv, file, line, col) {
            Some(UnsavedName { def: Some(def), .. }) => Some(ws.full_path(&def).into_owned()),
            Some(UnsavedName { place: Some(at), .. }) => at.file.to_str().and_then(|file| path_of(ws, overlays, conv, file, (at.line, at.col))).map(|(_, path)| path),
            _ => None,
        };
        // A type parameter or a primitive type.
        path.unwrap_or_else(|| raw_names::of_token(&document.text[name]).to_string())
    };
    let own = found.names.join("::");
    let path = match found.of_impl {
        Some((ty, Some(of_trait))) => format!("<{} as {}>::{own}", named(ty), named(of_trait)),
        Some((ty, None)) => format!("{}::{own}", named(ty)),
        None => ws.module_path_for_file(file).filter(|module| !module.is_empty()).map_or(own.clone(), |module| format!("{module}::{own}")),
    };
    Some((found.kind, path))
}
