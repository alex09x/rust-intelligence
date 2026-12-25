/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The uses of a name: references, highlights and rename. The index knows those in the indexed texts, new text is searched for more.

use super::closed::add_changed;
use super::given::{given, rename_new, Given};
use super::in_macros::{about_declared, place_to_ask, with_names_in_macros};
use super::macro_bodies::{in_body, InBody};
use super::places::{byte_of, nowhere, range, span, Place, Walk};
use super::typed::{Same, Target, Texts, Told, Uses};
use super::uses_now::{edits_of, now};
use super::{about, byte_at, byte_of_place, edited, in_index, kept, of_index, Asked, Files, Handler, IndexView, World};
use crate::live::LiveLocation;
use crate::lsp::closed_files::is_of_library;
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::navigation::variable::places_in_text;
use crate::lsp::navigation::{handle_references, live_db_for};
use crate::lsp::position_converter::Moved;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, DefKind, WorkspaceIndex};
use ridx_syntax::SyntaxKind;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;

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
                    // A line that was indexed is one in the body of a macro.
                    let why = if moved.line_before(start.0).is_some() { "no compiled code calls that part of the macro" } else { "the text is not indexed yet" };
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

impl IndexView {
    /// The answer of `handler` to a question about the uses of a name.
    pub(in crate::lsp) fn uses(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        let (asked, mut files) = (Asked::of(msg), edited(world.mr, world.ov));
        let method = msg["method"].as_str().unwrap_or_default();
        let (Some(at), Some(ws)) = (asked.at, world.mr.find_workspace_for_path(Path::new(&asked.file))) else { return handler(msg, world.mr, world.ov, world.conv) };
        let is_of_library = is_of_library(ws, &asked.file);
        if is_of_library && method == "textDocument/rename" {
            return Err(of_library(&asked, at, &mut world));
        }
        if let Some(open) = world.ov.get(&asked.file) {
            // All uses of a local variable are in the text, and so are those of a type parameter, but for the ones in macros.
            let (line, col) = (at.0 + 1, open.utf16_col_to_char_col(at.0 + 1, at.1));
            let places = places_in_text(Some(ws), open, line, col);
            if !places.all.is_empty() {
                let text = open.text.clone();
                let declared = places.declared.map(|(line, col)| (line - 1, open.char_col_to_utf16_col(line, col)));
                let known = handler(msg, world.mr, world.ov, world.conv)?;
                return match declared {
                    Some(declared) => with_names_in_macros(msg, (&asked, &text, declared), known, &files, &mut world, ws),
                    None => Ok(known),
                };
            }
        }
        if let Some(declared) = about_declared(msg, &asked, &files, &world, ws) {
            return self.uses(&declared, world, handler);
        }
        let text = text_of(&asked, &mut world);
        let Some(place) = raw_names::token_at(&text, byte_at(&text, at)) else { return handler(msg, world.mr, world.ov, world.conv) };
        let name = raw_names::of_token(&text[place.clone()]);
        if is_of_library && method == "textDocument/documentHighlight" {
            return in_library(msg, (&asked, at, &text), (ws, &files), world, handler);
        }
        if method != "textDocument/documentHighlight" {
            let sources = self.sources.of(ws);
            if let Some(unknown) = add_changed(&mut files, (ws, &sources), name, &mut world).filter(|_| method == "textDocument/rename") {
                return Err(LspError::request_failed(format!("Cannot rename `{name}`: {unknown} has another text than the one that was indexed, which is not known")));
            }
        }
        let in_macro = in_body(ws, (&asked.file, files.get(&asked.file).map(|moved| &**moved)), &text, place.start);
        let given = if method == "textDocument/rename" { given(msg, &asked, &files, &world)? } else { None };
        let question = match (files.get(&asked.file), given) {
            _ if in_macro.is_some() => match in_macro {
                Some(InBody::Known(place)) => Some(about(msg, &asked.uri, place)),
                _ => named_there(msg, (&asked, &text, place.start), &files, &world, ws),
            },
            // What a file uses that is not changed may be new too.
            (None, _) if files.is_empty() || is_known_at(ws, &asked.file, &text, place.start) => Some(msg.clone()),
            (None, _) => None,
            (_, Some(Given::New)) => return rename_new(msg, &asked, (at, &text), &files, world, handler),
            (_, Some(Given::Indexed(question))) => Some(question),
            _ => in_index(msg, &asked, &files, &world),
        };
        let Some(question) = question else { return self.uses_of_new(msg, &asked, (at, &text), files, world, handler) };
        let is_unindexed = files.get(&asked.file).is_some_and(|moved| moved.is_same());
        let is_elsewhere = Asked::of(&question).file != asked.file;
        let answer = if is_elsewhere && method == "textDocument/documentHighlight" {
            // Highlights of an item that is declared in another file are its references in this one.
            let mut answer = self.ask(&question, files, &mut world, &|msg, mr, ov, conv| Ok(handle_references(msg, mr.doc_ws(msg), ov, conv)));
            if let Ok(Value::Array(found)) = &mut answer.value {
                found.retain(|location| location["uri"].as_str().is_some_and(|uri| uri_to_path(uri) == asked.file));
                found.iter_mut().for_each(|location| *location = json!({ "range": location["range"], "kind": 1 }));
            }
            answer
        } else {
            self.ask(&question, files, &mut world, handler)
        };
        let is_kept = answer.files.is_empty();
        if is_kept && (answer.value.is_err() || self.in_macros.files(ws, name, world.conv).is_empty()) {
            return answer.value;
        }
        if is_unindexed && is_nothing(&answer.value) {
            return self.uses_of_new(msg, &asked, (at, &text), answer.files, world, handler);
        }
        now(msg, (&asked, at, &text), &question, ws, answer, &world, &mut self.in_macros)
    }

    /// The uses of an item that new text declares. The index has none.
    fn uses_of_new(&mut self, msg: &Value, asked: &Asked, (at, text): (Place, &str), files: Files, world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        let known = handler(msg, world.mr, world.ov, world.conv);
        let method = msg["method"].as_str().unwrap_or_default();
        let Some(ws) = world.mr.find_workspace_for_path(Path::new(&asked.file)).filter(|_| is_nothing(&known)) else { return known };
        let byte = byte_at(text, at);
        let Some(name) = raw_names::token_at(text, byte).map(|name| raw_names::of_token(&text[name])).filter(|name| !is_keyword(name)) else { return known };
        let texts = Texts { ws, now: world.ov, files: &files };
        let place = match texts.target_at(&asked.file, text, byte) {
            Some(Err(place)) => place,
            // On the name where it is declared.
            None if is_declared_at(text, byte) => declared_at(&asked.file, text, byte),
            _ => return known,
        };
        let is_item = place.file.to_str().and_then(|file| files.get(file)).is_some_and(|moved| is_item_at(&moved.now, byte_of_place(&moved.now, &place)));
        let target = Target::New(place, is_item);
        let mut found = Found::new(msg, if method == "textDocument/rename" { json!({ "changes": {} }) } else { json!([]) });
        let uses = Uses { texts, name, target: &target };
        for (file, moved) in files.iter().filter(|(file, _)| found.is_about(file, asked) && uses.can_be_in(file)).collect::<Vec<_>>() {
            let names = uses.in_new_text(file, moved, world.conv);
            found.add((file, &uri_of(file, world.ov), moved), DefKind::Local, name, names)?;
        }
        if is_item && method != "textDocument/documentHighlight" {
            for (file, moved, names) in uses.in_indexed_text(&self.sources.of(ws), world.ov, world.conv) {
                found.add((&file, &uri_of(&file, world.ov), &moved), DefKind::Local, name, names)?;
            }
        }
        if found.value["changes"].as_object().is_some_and(|changes| changes.is_empty()) {
            return known;
        }
        Ok(found.value)
    }

    /// Whether the name asked about can be renamed, and which part of the text it is.
    pub(in crate::lsp) fn prepare_rename(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        let (asked, files) = (Asked::of(msg), edited(world.mr, world.ov));
        let is_of_library = world.mr.find_workspace_for_path(Path::new(&asked.file)).is_some_and(|ws| is_of_library(ws, &asked.file));
        if let Some(at) = asked.at.filter(|_| is_of_library) {
            return Err(of_library(&asked, at, &mut world));
        }
        let known = handler(msg, world.mr, world.ov, world.conv);
        if let Some(declared) = named_in_macro(msg, &asked, &files, &mut world).filter(|_| known.is_err()) {
            return Ok(declared);
        }
        let Some(at) = asked.at.filter(|_| known.is_err() && !files.is_empty()) else { return known };
        let text = text_of(&asked, &mut world);
        let (line, byte) = (text.lines().nth(at.0 as usize).unwrap_or_default(), byte_at(&text, at));
        let Some(name) = raw_names::token_at(line, byte_of(line, at.1)) else { return known };
        let moved = files.get(&asked.file).filter(|moved| !moved.is_same()).cloned();
        if let Some((question, moved)) = in_index(msg, &asked, &files, &world).zip(moved) {
            let answer = self.ask(&question, files, &mut world, handler).value?;
            if kept(&asked, at, &moved, world.ov).is_some() {
                let texts = |uri: &str| (uri_to_path(uri) == asked.file).then_some(&*moved);
                return Ok(Walk { uri: &asked.uri, moved: &texts, is_strict: true, declared: &nowhere }.walk(&answer).unwrap_or(answer));
            }
        } else {
            let Some(ws) = world.mr.find_workspace_for_path(Path::new(&asked.file)) else { return known };
            let is_indexed = !files.contains_key(&asked.file) && is_known_at(ws, &asked.file, &text, byte_at(&text, (at.0, 0)) + name.start);
            let is_new = || matches!(Texts { ws, now: world.ov, files: &files }.target_at(&asked.file, &text, byte), Some(Err(_)));
            if is_keyword(&line[name.clone()]) || is_indexed || !(is_declared_at(&text, byte) || is_new()) {
                return known;
            }
        }
        let character = |byte: usize| super::places::character_of(line, byte);
        Ok(json!({ "range": range((at.0, character(name.start)), (at.0, character(name.end))), "placeholder": raw_names::of_token(&line[name]) }))
    }
}

/// Why the name at `at` is not renamed: it is in the source of a library, in the cache of Cargo or the toolchain. It is not the user's to
/// edit, and the index does not know where else the library uses an item.
fn of_library(asked: &Asked, at: Place, world: &mut World<'_>) -> LspError {
    let text = text_of(asked, world);
    let name = raw_names::token_at(&text, byte_at(&text, at)).map_or("", |name| raw_names::of_token(&text[name]));
    LspError::request_failed(format!("Cannot rename external symbol '{name}'"))
}

/// The highlights in the source of a library: what its text names there.
fn in_library(msg: &Value, (asked, at, text): (&Asked, Place, &str), (ws, files): (&WorkspaceIndex, &Files), world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
    let known = handler(msg, world.mr, world.ov, world.conv)?;
    let (texts, byte) = (Texts { ws, now: world.ov, files }, byte_at(text, at));
    let Some(name) = raw_names::token_at(text, byte).map(|name| raw_names::of_token(&text[name])) else { return Ok(known) };
    let declared = live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).declaration_at(ws, &asked.file, byte as u32, Some(world.ov));
    let target = match declared.and_then(|declared| texts.known_target(declared)).or_else(|| texts.target_at(&asked.file, text, byte)) {
        Some(Ok(def)) => Target::Indexed(def, HashSet::new(), None),
        Some(Err(place)) => Target::New(place, true),
        None => return Ok(known),
    };
    let all = Moved::new(String::new(), text.to_string());
    let names = Uses { texts, name, target: &target }.told(&asked.file, &all, |_, _| true, world.conv);
    let mut found = Found::new(msg, known);
    found.add((&asked.file, &asked.uri, &all), DefKind::Local, name, names)?;
    Ok(found.value)
}

/// The answer to `prepareRename` at the name of a variable, a parameter or a lifetime in the body of a macro.
fn named_in_macro(msg: &Value, asked: &Asked, files: &Files, world: &mut World<'_>) -> Option<Value> {
    let ws = world.mr.find_workspace_for_path(Path::new(&asked.file))?;
    about_declared(msg, asked, files, world, ws)?;
    let (text, at) = (text_of(asked, world), asked.at?);
    let name = super::in_macros::token_at(&text, byte_at(&text, at))?;
    let line = byte_at(&text, (at.0, 0));
    let character = |byte: usize| super::places::character_of(&text[line..], byte - line);
    Some(json!({ "range": range((at.0, character(name.start)), (at.0, character(name.end))), "placeholder": raw_names::of_token(&text[name]) }))
}

/// The question `msg` about the item that the name at byte `at` of `text` stands for by the text.
fn named_there(msg: &Value, (asked, text, at): (&Asked, &str, usize), files: &Files, world: &World<'_>, ws: &WorkspaceIndex) -> Option<Value> {
    let item = Texts { ws, now: world.ov, files }.target_at(&asked.file, text, at)?.ok()?;
    let (file, place) = place_to_ask(ws, &item, &mut of_index(files));
    Some(about(msg, &uri_of(&file, world.ov), place))
}

/// Whether a handler found nothing at the place asked about.
pub(super) fn is_nothing(answer: &LspResult<Value>) -> bool {
    match answer {
        Ok(value) => value.as_array().is_none_or(Vec::is_empty) && value.get("changes").is_none(),
        Err(error) => error.message.starts_with("No renameable symbol"),
    }
}

/// `self`, `Self`, `super` and `crate` are read as names, too.
pub(super) fn is_keyword(token: &str) -> bool {
    raw_names::is_keyword_in(token, 2015)
}

/// The text that the file asked about has now.
pub(super) fn text_of(asked: &Asked, world: &mut World<'_>) -> String {
    world.ov.get(&asked.file).map(|open| open.text.clone()).or_else(|| world.conv.text_of(&asked.file)).unwrap_or_default()
}

/// Whether the index knows the name at `byte` of `text`, the one that `file` had when it was indexed.
fn is_known_at(ws: &WorkspaceIndex, file: &str, text: &str, byte: usize) -> bool {
    let line = text[..byte].matches('\n').count() as u32 + 1;
    let name = raw_names::token_at(text, byte).map_or("", |name| raw_names::of_token(&text[name]));
    ws.is_known_at(&ws.resolved_reader_file_ids(file), (line, col_of(text, byte)), name)
}

/// The column of `byte` of `text`, in characters from 1.
fn col_of(text: &str, byte: usize) -> u32 {
    text[text[..byte].rfind('\n').map_or(0, |end| end + 1)..byte].chars().count() as u32 + 1
}

/// What the name at `byte` declares, if it does.
fn declared_kind(text: &str, byte: usize) -> Option<SyntaxKind> {
    let tree = ridx_syntax::parse(text);
    let node = tree.covering(byte);
    tree.parent(node).filter(|_| tree.kind(node) == SyntaxKind::Name).map(|item| tree.kind(item))
}

fn is_item_at(text: &str, byte: usize) -> bool {
    use SyntaxKind as K;
    matches!(declared_kind(text, byte), Some(K::Fn | K::Struct | K::Enum | K::Union | K::Trait | K::TypeAlias | K::Const | K::Static | K::MacroRules))
}

fn is_declared_at(text: &str, byte: usize) -> bool {
    is_item_at(text, byte) || matches!(declared_kind(text, byte), Some(SyntaxKind::TypeParam | SyntaxKind::ConstParam))
}

pub(super) fn declared_at(file: &str, text: &str, byte: usize) -> LiveLocation {
    let name = raw_names::token_at(text, byte).unwrap_or(byte..byte);
    let line = text[..name.start].matches('\n').count() as u32 + 1;
    let col = col_of(text, name.start);
    LiveLocation { file: file.into(), line, col, end_line: line, end_col: col + text[name].chars().count() as u32, live: true }
}

/// The document that the client has `file` as.
pub(super) fn uri_of(file: &str, ov: &OverlayManager) -> String {
    ov.get(file).map_or_else(|| path_to_uri(file), |open| open.uri.clone())
}
