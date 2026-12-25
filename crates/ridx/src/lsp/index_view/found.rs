/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The answer to a question about the uses of a name, which those in new text are added to: locations, highlights or edits.

use super::macro_bodies::macro_around;
use super::places::{range, span, Place};
use super::typed::{Same, Told};
use super::uses_now::edits_of;
use super::{byte_at, Asked};
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::position_converter::Moved;
use crate::lsp::protocol::uri_to_path;
use ridx_format::DefKind;
use serde_json::{json, Value};
use std::collections::HashSet;

/// The places that start a range of an answer: uses and declarations.
pub(super) fn starts(value: &Value, uri: &str, all: &mut HashSet<(String, Place)>) {
    if let Some((start, _)) = span(value) {
        all.insert((uri_to_path(uri), start));
        return;
    }
    match value {
        Value::Array(items) => items.iter().for_each(|item| starts(item, uri, all)),
        Value::Object(object) => {
            let uri = object.get("uri").or_else(|| object.get("textDocument")?.get("uri")).and_then(Value::as_str).unwrap_or(uri);
            for (key, value) in object {
                match value.as_object().filter(|_| key == "changes") {
                    Some(changes) => changes.iter().for_each(|(uri, edits)| starts(edits, uri, all)),
                    None => starts(value, uri, all),
                }
            }
        }
        _ => {}
    }
}

/// The answer to a request about uses, to which those in new text are added.
pub(super) struct Found<'a> {
    pub value: Value,
    method: &'a str,
    pub new_name: &'a str,
    has_declaration: bool,
}

impl<'a> Found<'a> {
    pub fn new(msg: &'a Value, value: Value) -> Self {
        let method = msg["method"].as_str().unwrap_or_default();
        let has_declaration = method != "textDocument/references" || msg["params"]["context"]["includeDeclaration"] != false;
        Self { value, method, new_name: msg["params"]["newName"].as_str().unwrap_or_default(), has_declaration }
    }

    pub fn is_rename(&self) -> bool {
        self.method == "textDocument/rename"
    }

    /// Whether uses in `file` are asked for, when the question is about a name of `asked`.
    pub fn is_about(&self, file: &str, asked: &Asked) -> bool {
        self.method != "textDocument/documentHighlight" || file == asked.file
    }

    /// Takes in what the names of the file `file`, `moved`, are that have the place `found`.
    pub fn add(&mut self, (file, uri, moved): (&str, &str, &Moved), kind: DefKind, name: &str, found: Told) -> LspResult<()> {
        for ((start, end), same) in found {
            match same {
                Same::Declared if !self.has_declaration => {}
                Same::Yes | Same::Declared => {
                    let edits = if self.is_rename() { edits_of(kind, moved, (start, end), self.new_name) } else { vec![(range(start, end), String::new())] };
                    edits.into_iter().for_each(|(range, new_text)| self.add_one(file, uri, range, &new_text, same));
                }
                Same::Unknown if self.is_rename() => {
                    let line = start.0 + 1;
                    let is_in_macro = macro_around(&ridx_syntax::parse(&moved.now), byte_at(&moved.now, start)).is_some();
                    let why = if is_in_macro { "no compiled code calls that part of the macro" } else { "the text is not indexed yet" };
                    return Err(LspError::request_failed(format!("Cannot tell whether `{name}` in line {line} of {file} is the one to rename: {why}")));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// A use is a location, a highlight or an edit. The edits of a rename are under their documents.
    fn add_one(&mut self, file: &str, uri: &str, range: Value, new_text: &str, same: Same) {
        match self.method {
            "textDocument/rename" => {
                let edit = json!({ "range": range, "newText": new_text });
                let is_file = |uri: &str| uri_to_path(uri) == file;
                if let Some(changes) = self.value.get_mut("changes").and_then(Value::as_object_mut) {
                    let key = changes.keys().find(|uri| is_file(uri)).map_or(uri, String::as_str).to_string();
                    push(changes.entry(key).or_insert_with(|| json!([])), edit.clone());
                }
                if let Some(documents) = self.value.get_mut("documentChanges").and_then(Value::as_array_mut) {
                    match documents.iter_mut().find(|document| document["textDocument"]["uri"].as_str().is_some_and(is_file)) {
                        Some(document) => push(&mut document["edits"], edit),
                        // The files that a rename moves come last.
                        None => documents.insert(0, json!({ "textDocument": { "uri": uri, "version": null }, "edits": [edit] })),
                    }
                }
            }
            "textDocument/documentHighlight" => push(&mut self.value, json!({ "range": range, "kind": if same == Same::Declared { 3 } else { 1 } })),
            _ => push(&mut self.value, json!({ "uri": uri, "range": range })),
        }
    }
}

fn push(list: &mut Value, item: Value) {
    if !list.is_array() {
        *list = json!([]);
    }
    if let Some(list) = list.as_array_mut().filter(|list| list.iter().all(|known| known["range"] != item["range"] || known["uri"] != item["uri"])) {
        list.push(item);
    }
}
