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
use super::given::{given, item_before, Given};
use super::places::{byte_of, position, range, span, Place, Walk};
use super::typed::{can_be_hidden, Same, Target, Texts, Told, Uses};
use super::{byte_at, byte_of_place, edited, in_index, kept, Answer, Asked, Files, Handler, IndexView, World};
use crate::live::LiveLocation;
use crate::lsp::editing::rename_special::{field_edit_new_text, local_edit_new_text};
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::navigation::{handle_references, live_db_for};
use crate::lsp::position_converter::{Moved, PositionConverter};
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, DefKind, WorkspaceIndex};
use ridx_syntax::SyntaxKind;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;

/// The places that start a range of an answer: uses and declarations.
fn starts(value: &Value, uri: &str, all: &mut HashSet<(String, Place)>) {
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
struct Found<'a> {
    value: Value,
    method: &'a str,
    new_name: &'a str,
    has_declaration: bool,
}

impl<'a> Found<'a> {
    fn new(msg: &'a Value, value: Value) -> Self {
        let method = msg["method"].as_str().unwrap_or_default();
        let has_declaration = method != "textDocument/references" || msg["params"]["context"]["includeDeclaration"] != false;
        Self { value, method, new_name: msg["params"]["newName"].as_str().unwrap_or_default(), has_declaration }
    }

    fn is_rename(&self) -> bool {
        self.method == "textDocument/rename"
    }

    /// Whether uses in `file` are asked for, when the question is about a name of `asked`.
    fn is_about(&self, file: &str, asked: &Asked) -> bool {
        self.method != "textDocument/documentHighlight" || file == asked.file
    }

    /// Takes in what the names of the file `file`, `moved`, are that have the place `found`.
    fn add(&mut self, (file, uri, moved): (&str, &str, &Moved), kind: DefKind, name: &str, found: Told) -> LspResult<()> {
        for ((start, end), same) in found {
            match same {
                Same::Declared if !self.has_declaration => {}
                Same::Yes | Same::Declared => {
                    let new_text = if self.is_rename() { new_text(kind, moved, start, end, self.new_name) } else { String::new() };
                    self.add_one(file, uri, range(start, end), &new_text, same);
                }
                Same::Unknown if self.is_rename() => {
                    let line = start.0 + 1;
                    return Err(LspError::request_failed(format!("Cannot tell whether `{name}` in line {line} of {file} is the one to rename: the text is not indexed yet")));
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
        if let Some(open) = world.ov.get(&asked.file) {
            // All uses of a local variable are in the text.
            let (line, col) = (at.0 + 1, open.utf16_col_to_char_col(at.0 + 1, at.1));
            if !open.find_local_binding_references(line, col).is_empty() {
                return handler(msg, world.mr, world.ov, world.conv);
            }
        }
        let text = text_of(&asked, &mut world);
        let Some(place) = raw_names::token_at(&text, byte_at(&text, at)) else { return handler(msg, world.mr, world.ov, world.conv) };
        let name = raw_names::of_token(&text[place.clone()]);
        if method != "textDocument/documentHighlight" {
            let sources = self.sources.of(ws);
            if let Some(unknown) = add_changed(&mut files, (ws, &sources), name, &mut world).filter(|_| method == "textDocument/rename") {
                return Err(LspError::request_failed(format!("Cannot rename `{name}`: {unknown} has another text than the one that was indexed, which is not known")));
            }
        }
        let given = if method == "textDocument/rename" { given(msg, &asked, &files, &world) } else { None };
        let question = match (files.get(&asked.file), given) {
            // What a file uses that is not changed may be new too.
            (None, _) if files.is_empty() || is_known_at(ws, &asked.file, &text, place.start) => Some(msg.clone()),
            (None, _) => None,
            (_, Some(Given::New)) => return handler(msg, world.mr, world.ov, world.conv),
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
        if answer.files.is_empty() {
            return answer.value;
        }
        if is_unindexed && is_nothing(&answer.value) {
            return self.uses_of_new(msg, &asked, (at, &text), answer.files, world, handler);
        }
        now(msg, &asked, &question, ws, answer, &world)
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
        let known = handler(msg, world.mr, world.ov, world.conv);
        let Some(at) = asked.at.filter(|_| known.is_err() && !files.is_empty()) else { return known };
        let text = text_of(&asked, &mut world);
        let (line, byte) = (text.lines().nth(at.0 as usize).unwrap_or_default(), byte_at(&text, at));
        let Some(name) = raw_names::token_at(line, byte_of(line, at.1)) else { return known };
        let moved = files.get(&asked.file).filter(|moved| !moved.is_same()).cloned();
        if let Some((question, moved)) = in_index(msg, &asked, &files, &world).zip(moved) {
            let answer = self.ask(&question, files, &mut world, handler).value?;
            if kept(&asked, at, &moved, world.ov).is_some() {
                let texts = |uri: &str| (uri_to_path(uri) == asked.file).then_some(&*moved);
                return Ok(Walk { uri: &asked.uri, moved: &texts, is_strict: true }.walk(&answer).unwrap_or(answer));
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

/// Whether a handler found nothing at the place asked about.
fn is_nothing(answer: &LspResult<Value>) -> bool {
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
fn text_of(asked: &Asked, world: &mut World<'_>) -> String {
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
fn uri_of(file: &str, ov: &OverlayManager) -> String {
    ov.get(file).map_or_else(|| path_to_uri(file), |open| open.uri.clone())
}

/// The answer for the indexed texts, with its places in the text of now and the uses in new text.
fn now(msg: &Value, asked: &Asked, question: &Value, ws: &WorkspaceIndex, answer: Answer, world: &World<'_>) -> LspResult<Value> {
    let Answer { value, files, mut conv } = answer;
    let value = value?;
    let moved = |uri: &str| files.get(&uri_to_path(uri)).map(|moved| &**moved);
    // The highlights are in the document asked about.
    let mut found = Found::new(msg, Walk { uri: &asked.uri, moved: &moved, is_strict: true }.walk(&value).unwrap_or(Value::Null));
    let of = Asked::of(question);
    let (at, text) = (of.at.unwrap_or_default(), conv.text_of(&of.file).unwrap_or_default());
    // The name asked about can be one that a `use … as` gives. A rename is about that one alone.
    let written = raw_names::token_at(&text, byte_at(&text, at)).map(|word| raw_names::of_token(&text[word]).to_string());
    let at = item_before(&text, at).unwrap_or(at);
    let Some(def) = ws.find_definition_at(&of.file, at.0 + 1, conv.utf16_col_to_char_col(&of.file, at.0 + 1, at.1)) else { return Ok(found.value) };
    let mut places = HashSet::new();
    starts(&value, &asked.uri, &mut places);
    let name = def.name.rsplit("::").next().unwrap_or(def.name).to_string();
    let given = written.filter(|written| *written != name && !is_keyword(written) && can_be_hidden(def.kind));
    let names: Vec<String> = if found.is_rename() && given.is_some() { given.into_iter().collect() } else { std::iter::once(name).chain(given).collect() };
    let kind = def.kind;
    let target = Target::Indexed(def, places);
    for name in &names {
        let uses = Uses { texts: Texts { ws, now: world.ov, files: &files }, name, target: &target };
        for (file, moved) in files.iter().filter(|(file, _)| found.is_about(file, asked) && uses.can_be_in(file)).collect::<Vec<_>>() {
            let uri = uri_of(file, world.ov);
            let is_imported_anew = world.ov.get(file).is_some_and(|open| open.imports_changed_for(name));
            let names = uses.in_new_text(file, moved, &mut conv);
            let is_hidden = is_imported_anew || names.iter().any(|(_, same)| *same == Same::No);
            found.add((file, &uri, moved), kind, name, names)?;
            if is_hidden && can_be_hidden(kind) {
                drop_others(&mut found.value, &uri, &uses, (file, moved, is_imported_anew), &mut conv);
            }
        }
    }
    Ok(found.value)
}

/// What a rename writes at a use: with the name of the field in front where the braces of a struct had only one name for both.
fn new_text(kind: DefKind, moved: &Moved, start: Place, end: Place, new_name: &str) -> String {
    if !matches!(kind, DefKind::Field | DefKind::Local) {
        return new_name.to_string();
    }
    let lines: Vec<&str> = moved.now.lines().collect();
    let line = lines.get(start.0 as usize).copied().unwrap_or_default();
    let col = |character: u32| line[..byte_of(line, character)].chars().count() as u32 + 1;
    let name = &line[byte_of(line, start.1)..byte_of(line, end.1)];
    if kind == DefKind::Local {
        return local_edit_new_text(&lines, start.0 + 1, col(start.1), col(end.1), name, new_name);
    }
    field_edit_new_text(&lines, start.0 + 1, col(start.1), col(end.1), false, name, new_name)
}

/// Takes out of `found` the places of `file` whose name stands for something else since: new text imports or declares another item of that
/// name.
fn drop_others(found: &mut Value, uri: &str, uses: &Uses<'_>, (file, moved, is_imported_anew): (&str, &Moved, bool), conv: &mut PositionConverter) {
    let mut places = HashSet::new();
    starts(found, uri, &mut places);
    let of_file = places.into_iter().filter(|(of, place)| of == file && moved.line_before(place.0).is_some()).map(|(_, place)| place);
    let of_file: Vec<(Place, u32)> = of_file.map(|place| (place, byte_at(&moved.now, place) as u32)).collect();
    let bytes: Vec<u32> = of_file.iter().map(|(_, byte)| *byte).collect();
    let texts = &uses.texts;
    let targets = live_db_for(texts.ws).lock().unwrap_or_else(|e| e.into_inner()).name_targets(texts.ws, file, &bytes, Some(texts.now)).unwrap_or_default();
    let mut others = Vec::new();
    for ((place, _), target) in of_file.into_iter().zip(targets) {
        // Without a new import only what new text declares can hide the item.
        let is_other = match target.and_then(|target| texts.known_target(target)) {
            Some(Err(place)) => texts.is_new(&place),
            Some(found) => is_imported_anew && uses.is_target(found, conv) == Same::No,
            None => false,
        };
        if is_other {
            others.push(position(place));
        }
    }
    if !others.is_empty() {
        without(found, uri, uri, &others);
    }
}

/// Takes the ranges that start at one of `others` in the document `uri` out of the lists of `value`.
fn without(value: &mut Value, uri: &str, of: &str, others: &[Value]) {
    match value {
        Value::Array(items) => {
            let is_there = |of: &str| of == uri || uri_to_path(of) == uri_to_path(uri);
            items.retain(|item| !others.contains(&item["range"]["start"]) || !is_there(item["uri"].as_str().unwrap_or(of)));
            items.iter_mut().for_each(|item| without(item, uri, of, others));
        }
        Value::Object(object) => {
            let of = object.get("textDocument").and_then(|document| document["uri"].as_str()).unwrap_or(of).to_string();
            for (key, value) in object.iter_mut() {
                match value.as_object_mut().filter(|_| key == "changes") {
                    Some(changes) => changes.iter_mut().for_each(|(of, edits)| without(edits, uri, of, others)),
                    None => without(value, uri, &of, others),
                }
            }
        }
        _ => {}
    }
}
