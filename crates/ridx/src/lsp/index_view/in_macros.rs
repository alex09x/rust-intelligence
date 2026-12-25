/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in the bodies of macros that stand for a variable, a parameter or a lifetime of the code around the macro or its call:
//! `'t` in a macro that is called in an `impl<'t>`. The other places of such a name are in its item, and the text has them.

use super::places::{byte_of_col, character_of, Place};
use super::typed::{name_of, place_of, Same};
use super::uses::{uri_of, Found};
use super::{about, byte_at, of_index, Asked, Files, World};
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::position_converter::{Moved, OnDisk, PositionConverter};
use crate::lsp::protocol::path_to_uri;
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
use serde_json::Value;
use std::sync::Arc;

/// Where to ask about `def` in the indexed texts: at its declaration, and for what a macro made at another place that names it.
pub(super) fn place_to_ask(ws: &WorkspaceIndex, def: &ResolvedDefinition<'_>, conv: &mut PositionConverter) -> (String, Place) {
    let Some(named) = Some(def).filter(|def| def.is_macro_expansion).and_then(|def| ws.place_of_made(def)) else { return place_of(def, conv) };
    let file = name_of(&named.resolved_path());
    let character = conv.char_col_to_utf16_col(&file, named.span.start_line(), named.span.start_col());
    (file, (named.span.start_line() - 1, character))
}

/// The name or the lifetime at byte `at` of `text`.
pub(super) fn token_at(text: &str, at: usize) -> Option<std::ops::Range<usize>> {
    let quote = usize::from(text[at..].starts_with('\''));
    let name = raw_names::token_at(text, at + quote)?;
    let start = name.start - usize::from(text[..name.start].ends_with('\''));
    Some(start..name.end)
}

/// The same question as `msg`, when that is about such a name: about the place where it is declared.
pub(super) fn about_declared(msg: &Value, asked: &Asked, files: &Files, world: &World<'_>, ws: &WorkspaceIndex) -> Option<Value> {
    let at = asked.at?;
    let (line, character) = match files.get(&asked.file) {
        Some(moved) => {
            let text = moved.now.lines().nth(at.0 as usize)?;
            let span = token_at(text, super::places::byte_of(text, at.1))?;
            let ((line, start), _) = moved.before(at.0, (character_of(text, span.start), character_of(text, span.end)))?;
            (line, start)
        }
        None => at,
    };
    let mut conv = of_index(files);
    let def = ws.declared_around_macro(&asked.file, line + 1, conv.utf16_col_to_char_col(&asked.file, line + 1, character))?;
    let (file, place) = place_of(&def, &mut conv);
    if msg["method"] == "textDocument/documentHighlight" && file != asked.file {
        return None;
    }
    let len = def.name.rsplit("::").next().unwrap_or(def.name).encode_utf16().count() as u32;
    let (place, _) = files.get(&file).map_or(Some((place, place)), |moved| moved.found((place, (place.0, place.1 + len))))?;
    let uri = world.ov.get(&file).map_or_else(|| path_to_uri(&file), |open| open.uri.clone());
    Some(about(msg, &uri, place))
}

/// Adds the names in the bodies of macros to `known`, the places in `text` of a variable, a parameter or a lifetime, which it declares at
/// `declared`.
pub(super) fn with_names_in_macros(
    msg: &Value,
    (asked, text, declared): (&Asked, &str, Place),
    known: Value,
    files: &Files,
    world: &mut World<'_>,
    ws: &WorkspaceIndex,
) -> LspResult<Value> {
    let Some(token) = token_at(text, byte_at(text, declared)) else { return Ok(known) };
    let is_lifetime = text[token.clone()].starts_with('\'');
    let name = raw_names::of_token(&text[token.clone()]);
    // A declaration that was edited is where it was in the indexed text.
    let before = match files.get(&asked.file) {
        Some(moved) => {
            let len = text[token].encode_utf16().count() as u32;
            let Some((start, _)) = moved.before(declared.0, (declared.1, declared.1 + len)) else { return Ok(known) };
            start
        }
        None => declared,
    };
    let mut conv = of_index(files);
    let place = (before.0 + 1, conv.utf16_col_to_char_col(&asked.file, before.0 + 1, before.1));
    let mut found = Found::new(msg, known);
    let refs = match ws.names_in_macros_of(name, &asked.file, place) {
        Ok(refs) => refs,
        Err(refusal) if found.is_rename() => return Err(LspError::request_failed(refusal.message())),
        Err(_) => return Ok(found.value),
    };
    let new_name = format!("'{}", found.new_name.trim_start_matches('\''));
    if is_lifetime {
        found.new_name = &new_name;
    }
    for r in refs {
        let file = name_of(&r.resolved_path());
        if !found.is_about(&file, asked) {
            continue;
        }
        let moved = files.get(&file).cloned().or_else(|| match world.conv.on_disk(ws, &file) {
            OnDisk::Moved(moved) => Some(moved),
            _ => world.ov.get(&file).map(|open| open.text.clone()).or_else(|| world.conv.text_of(&file)).map(|text| Arc::new(Moved::new(text.clone(), text))),
        });
        let line = r.span.start_line() - 1;
        // Also on a line that was edited.
        let now = |moved: &Moved| {
            let text = moved.indexed.lines().nth(line as usize)?;
            let character = |col: u32| character_of(text, byte_of_col(text, col));
            moved.found(((line, character(r.span.start_col())), (line, character(r.span.end_col()))))
        };
        let Some((moved, span)) = moved.and_then(|moved| now(&moved).map(|now| (moved, now))) else {
            if found.is_rename() {
                return Err(LspError::request_failed(format!(
                    "Cannot rename `{name}`: the body of the macro in {file} that has it, line {} when it was indexed, was edited",
                    line + 1
                )));
            }
            continue;
        };
        let kind = if is_lifetime { DefKind::LifetimeParam } else { DefKind::Local };
        found.add((&file, &uri_of(&file, world.ov), &moved), kind, name, vec![(span, Same::Yes)])?;
    }
    Ok(found.value)
}
