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

/// The documents that `answer`, that to a rename, changes, with their edits. One that moves files has no `changes`.
pub(super) fn documents_of(answer: &Value) -> Vec<(&str, &Value)> {
    if let Some(changes) = answer["changes"].as_object() {
        return changes.iter().map(|(uri, edits)| (uri.as_str(), edits)).collect();
    }
    let documents = answer["documentChanges"].as_array().into_iter().flatten();
    documents.filter_map(|document| Some((document["textDocument"]["uri"].as_str()?, &document["edits"]))).collect()
}

/// `answer`, that to a question about the document `uri`, without what it has in `files`.
pub(super) fn without(mut answer: Value, uri: &str, files: &[String]) -> Value {
    let is_in = |uri: &str| files.contains(&uri_to_path(uri));
    if let Some(all) = answer.as_array_mut() {
        all.retain(|one| !is_in(one["uri"].as_str().unwrap_or(uri)));
    }
    if let Some(changes) = answer.get_mut("changes").and_then(Value::as_object_mut) {
        changes.retain(|uri, _| !is_in(uri));
    }
    if let Some(documents) = answer.get_mut("documentChanges").and_then(Value::as_array_mut) {
        documents.retain(|document| !document["textDocument"]["uri"].as_str().is_some_and(is_in));
    }
    answer
}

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
    /// Where new text declares the item.
    pub declared: Vec<Value>,
    /// Whether the file is gone that declared the item to be renamed.
    pub is_gone: bool,
}

impl<'a> Found<'a> {
    pub fn new(msg: &'a Value, value: Value) -> Self {
        let method = msg["method"].as_str().unwrap_or_default();
        let has_declaration = method != "textDocument/references" || msg["params"]["context"]["includeDeclaration"] != false;
        Self { value, method, new_name: msg["params"]["newName"].as_str().unwrap_or_default(), has_declaration, declared: Vec::new(), is_gone: false }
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
            if same == Same::Declared {
                self.declared.push(json!({ "uri": uri, "range": range(start, end) }));
            }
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

    /// Takes out the places of `file` that are something else by `told`. On a line that is new since the index was made it can know them by an import that
    /// one from a new dependency hides.
    pub fn take_out(&mut self, file: &str, told: &Told) {
        let places: Vec<Place> = told.iter().filter(|(_, same)| *same == Same::No).map(|((start, _), _)| *start).collect();
        if places.is_empty() {
            return;
        }
        let is_there = |one: &Value| span(&one["range"]).is_some_and(|(from, to)| places.iter().any(|place| from <= *place && *place <= to));
        let is_file = |uri: &str| uri_to_path(uri) == file;
        let take_out = |edits: &mut Value| edits.as_array_mut().into_iter().for_each(|edits| edits.retain(|edit| !is_there(edit)));
        if let Some(all) = self.value.as_array_mut() {
            all.retain(|one| !is_there(one) || one["uri"].as_str().is_some_and(|uri| !is_file(uri)));
        }
        if let Some(changes) = self.value.get_mut("changes").and_then(Value::as_object_mut) {
            changes.iter_mut().filter(|(uri, _)| is_file(uri)).for_each(|(_, edits)| take_out(edits));
            changes.retain(|_, edits| edits.as_array().is_none_or(|edits| !edits.is_empty()));
        }
        if let Some(documents) = self.value.get_mut("documentChanges").and_then(Value::as_array_mut) {
            documents.iter_mut().filter(|document| document["textDocument"]["uri"].as_str().is_some_and(is_file)).for_each(|document| take_out(&mut document["edits"]));
            documents.retain(|document| document["edits"].as_array().is_none_or(|edits| !edits.is_empty()));
        }
    }

    /// Adds an edit to those of a rename, which are under their documents.
    pub fn add_edit(&mut self, file: &str, uri: &str, range: Value, new_text: &str) {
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

    /// Adds the files that `other`, the answer to another rename, moves.
    pub fn add_moves(&mut self, other: &Value) {
        self.move_files(other["documentChanges"].as_array().into_iter().flatten().filter(|change| change["kind"].is_string()).collect());
    }

    /// Adds these changes, each of which moves a file.
    pub fn move_files(&mut self, moves: Vec<&Value>) {
        if moves.is_empty() {
            return;
        }
        if !self.value["documentChanges"].is_array() {
            let edits = documents_of(&self.value).into_iter().map(|(uri, edits)| json!({ "textDocument": { "uri": uri, "version": null }, "edits": edits }));
            self.value["documentChanges"] = edits.collect();
        }
        // The client takes one of the two.
        self.value.as_object_mut().map(|value| value.remove("changes"));
        if let Some(changes) = self.value["documentChanges"].as_array_mut() {
            for change in moves {
                if !changes.contains(change) {
                    changes.push(change.clone());
                }
            }
        }
    }

    /// A use is a location, a highlight or an edit.
    fn add_one(&mut self, file: &str, uri: &str, range: Value, new_text: &str, same: Same) {
        match self.method {
            "textDocument/rename" => self.add_edit(file, uri, range, new_text),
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
