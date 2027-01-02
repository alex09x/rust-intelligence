/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Questions that the index answers, while files have another text than the one it was made from: they are edited, or changed on
//! disk. The question is taken to the indexed text, and the handler sees the documents and files as they were indexed. The places of
//! its answer are taken to the text of now, and the uses in text that is new are added.

mod alternatives;
mod asked_there;
mod behind;
mod bound_names;
mod by_macros;
mod by_text;
mod calls;
mod closed;
mod conditional_texts;
pub(super) mod conditions;
mod derived;
mod features;
mod file_facts;
mod flags;
mod found;
mod given;
mod givers;
mod hierarchy;
mod implementations;
mod in_calls;
mod in_library;
mod in_macros;
mod incomplete;
mod is_target;
mod left_out;
mod look;
mod macro_bodies;
mod matched;
mod metavariables;
mod module_lines;
mod moved_items;
mod moved_modules;
mod names_left_out;
mod new_programs;
mod new_symbols;
mod older_names;
mod other_crates;
mod places;
mod possible;
mod requests;
mod setting;
mod shared_roots;
mod taken;
mod target;
mod text_crates;
mod text_or_unit;
mod text_read;
mod through_crates;
mod twins;
mod typed;
mod uses;
mod uses_left_behind;
mod uses_left_out;
mod uses_now;
mod visibilities;
mod with_text_crates;
mod without_index;

pub(super) use conditions::{conditions_around, Condition, Macros};
pub(super) use setting::can_be_without;
pub(crate) use text_crates::TextCrates;

use super::closed_files::is_of_library;
use super::error::LspResult;
use super::position_converter::{Moved, OnDisk, PositionConverter};
use super::protocol::{path_to_uri, uri_to_path};
use super::MultiRootWorkspace;
use crate::live::LiveLocation;
use crate::overlay::{DocumentOverlay, OverlayManager};
use places::{byte_of, byte_of_col, documents, place, position, Place, Walk};
use ridx_format::canonicalize_cached;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;
use typed::Texts;

/// The files that have another text now than the one that was indexed.
type Files = BTreeMap<String, Arc<Moved>>;

pub(super) type Handler<'h> = dyn Fn(&Value, &MultiRootWorkspace, &OverlayManager, &mut PositionConverter) -> LspResult<Value> + 'h;

/// What a request is answered from.
pub(super) struct World<'w> {
    pub mr: &'w MultiRootWorkspace,
    pub ov: &'w mut OverlayManager,
    pub conv: &'w mut PositionConverter,
}

/// The document and the place in it that a request is about.
struct Asked {
    uri: String,
    file: String,
    at: Option<Place>,
}

impl Asked {
    fn of(msg: &Value) -> Self {
        let params = &msg["params"];
        let documents = [&params["textDocument"], &params["item"], &params["data"]];
        let uri = documents.into_iter().find_map(|document| document["uri"].as_str()).unwrap_or_default().to_string();
        Self { file: uri_to_path(&uri), uri, at: place(&params["position"]) }
    }
}

/// `msg` with another place asked about.
fn about(msg: &Value, uri: &str, at: Place) -> Value {
    let mut msg = msg.clone();
    msg["params"]["textDocument"]["uri"] = json!(uri);
    msg["params"]["position"] = position(at);
    msg
}

/// The answer of a handler about an item, with the places of now.
struct Items {
    value: LspResult<Value>,
    files: Files,
    /// Whether the index does not have the item, or the file asked about.
    is_new: bool,
}

/// The answer of a handler for the indexed texts.
struct Answer {
    value: LspResult<Value>,
    files: Files,
    conv: PositionConverter,
}

/// The open documents that have another text than the one that was indexed, or none that was.
fn edited(mr: &MultiRootWorkspace, ov: &OverlayManager) -> Files {
    let texts = |file: String| {
        let document = ov.get(&file).filter(|document| document.is_dirty())?;
        let is_indexed = mr.find_workspace_for_path(Path::new(&file)).is_some_and(|ws| !ws.resolved_reader_file_ids(&file).is_empty() && !ws.is_only_read(&file));
        let moved = if is_indexed {
            // The source of a dependency is indexed as it is on disk.
            let indexed = document.compiled_text.clone().or_else(|| document.disk_text.clone().filter(|_| document.unhashed_source))?;
            Moved::new(indexed, document.text.clone())
        } else {
            Moved::unindexed(document.text.clone())
        };
        Some((file, Arc::new(moved)))
    };
    ov.open_file_paths().into_iter().filter_map(texts).collect()
}

/// The open documents and files as they were indexed, for the time of a question.
#[derive(Default)]
pub struct IndexView {
    /// Documents with the text that was indexed, kept for the next question.
    indexed: HashMap<String, DocumentOverlay>,
    /// What was open under the names that they have now.
    aside: Vec<(String, Option<DocumentOverlay>)>,
    sources: closed::Sources,
    in_macros: macro_bodies::NamesInMacros,
    left_out: names_left_out::NamesLeftOut,
    text_crates: text_crates::AllTextCrates,
    /// Where new text declares the item that is asked about, and whether the file is gone that did.
    declared: Vec<Value>,
    is_gone: bool,
    possible: possible::Possible,
    /// What the client is to show the user, after the answer.
    messages: Vec<String>,
}

impl IndexView {
    fn stand_in(&mut self, ov: &mut OverlayManager, file: &str, text: &str) {
        let now = ov.close(file);
        let known = self.indexed.remove(file).filter(|document| document.text == text);
        let (uri, version) = now.as_ref().map_or_else(|| (path_to_uri(file), DocumentOverlay::NOT_OPEN), |document| (document.uri.clone(), document.version));
        let mut document = known.unwrap_or_else(|| DocumentOverlay::new_with_provenance(uri, file, version, text.to_string(), true));
        document.version = version;
        ov.insert_overlay(file, document);
        self.aside.push((file.to_string(), now));
    }

    pub(super) fn take_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.messages)
    }

    /// Puts the open documents back.
    pub(super) fn end(&mut self, ov: &mut OverlayManager) {
        for (file, now) in self.aside.drain(..) {
            if let Some(document) = ov.close(&file) {
                self.indexed.insert(file.clone(), document);
            }
            if let Some(document) = now {
                ov.insert_overlay(&file, document);
            }
        }
    }

    /// What `handler` answers to `question`, which is about the indexed texts. `files` are the ones known to have another text now.
    fn ask(&mut self, question: &Value, mut files: Files, world: &mut World<'_>, handler: &Handler<'_>) -> Answer {
        for (file, moved) in &files {
            self.stand_in(world.ov, file, &moved.indexed);
        }
        let mut own = of_index(&files);
        loop {
            let conv = if files.is_empty() { &mut *world.conv } else { &mut own };
            let (mut value, mut names) = conv.reads(|conv| handler(question, world.mr, world.ov, conv));
            value.iter_mut().for_each(|value| as_the_client_has(value, question, world));
            let mut uris = BTreeSet::new();
            documents(value.as_ref().unwrap_or(&Value::Null), &mut uris);
            names.extend(uris.iter().map(|uri| uri_to_path(uri)));
            let mut found = Vec::new();
            for file in names.into_iter().filter(|file| !files.contains_key(file) && world.ov.get(file).is_none()) {
                let ws = world.mr.find_workspace_for_path(Path::new(&file));
                if let Some(OnDisk::Moved(moved)) = ws.map(|ws| world.conv.on_disk(ws, &file)) {
                    found.push((file, moved));
                }
            }
            if found.is_empty() {
                self.end(world.ov);
                return Answer { value, files, conv: own };
            }
            // It read a file that is none of the texts that were indexed.
            for (file, moved) in &found {
                self.stand_in(world.ov, file, &moved.indexed);
            }
            files.extend(found);
            own = of_index(&files);
        }
    }

    /// The answer of `handler` for the text as it is now, or when that is nothing in an edited document, the one for the indexed texts.
    pub(super) fn now_or_indexed(&mut self, msg: &Value, world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        let now = handler(msg, world.mr, world.ov, world.conv);
        let is_edited = world.ov.get(&Asked::of(msg).file).is_some_and(|document| document.is_dirty());
        if is_edited && matches!(now, Ok(Value::Null)) {
            return self.items(msg, world, handler);
        }
        now
    }

    /// The answer of `handler`, a list of items or an item: implementations, a hierarchy, symbols, a code lens.
    pub(super) fn items(&mut self, msg: &Value, world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        self.items_and_files(msg, world, handler).value
    }

    /// The same, with the files known to have another text now: the ones that are edited, and those the answer leads into.
    fn items_and_files(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> Items {
        let (asked, files) = (Asked::of(msg), edited(world.mr, world.ov));
        let is_unindexed = files.get(&asked.file).is_some_and(|moved| moved.is_unindexed);
        let question = match (files.get(&asked.file), asked.at) {
            (None, _) => Some(msg.clone()),
            // The index can have what the name there stands for.
            (Some(_), Some(at)) if is_unindexed => named(&asked, at, &files, &world).map(|(file, at)| about(msg, &path_to_uri(&file), at)),
            (Some(_), _) => in_index(msg, &asked, &files, &world),
        };
        let Some(question) = question else {
            // The index has nothing of an item that is new.
            let value = if msg["params"]["item"].is_object() { Ok(json!([])) } else { handler(msg, world.mr, world.ov, world.conv) };
            return Items { value, files, is_new: true };
        };
        let is_of_library = || world.mr.find_workspace_for_path(Path::new(&asked.file)).is_some_and(|ws| is_of_library(ws, &asked.file));
        let is_new = is_unindexed && !is_of_library();
        Items { is_new, ..self.items_now(msg, &question, files, &mut world, handler) }
    }

    /// What `handler` answers to `question`, which is about the indexed texts, with the places of now.
    fn items_now(&mut self, msg: &Value, question: &Value, files: Files, world: &mut World<'_>, handler: &Handler<'_>) -> Items {
        let Answer { value, files, .. } = self.ask(question, files, world, handler);
        let value = match value {
            Ok(value) if !files.is_empty() => value,
            value => return Items { value, files, is_new: false },
        };
        let uri = Asked::of(question).uri;
        let moved = |uri: &str| files.get(&uri_to_path(uri)).map(|moved| &**moved);
        let declared = |uri: &str, at: Place| {
            let ws = world.mr.find_workspace_for_path(Path::new(&uri_to_path(uri)))?;
            Texts { ws, now: world.ov, files: &files }.item_now(uri, at)
        };
        let mut value = Walk { uri: &uri, moved: &moved, is_strict: false, declared: &declared }.walk(&value).unwrap_or(Value::Null);
        if msg["method"] == "codeLens/resolve" {
            for key in ["range", "data"] {
                value[key] = msg["params"][key].clone();
            }
        }
        Items { value: Ok(value), files, is_new: false }
    }
}

/// Gives the documents of `value`, the answer to `question`, the names that the client has for them. The index can have a file by a link.
fn as_the_client_has(value: &mut Value, question: &Value, world: &World<'_>) {
    let asked = Asked::of(question);
    if !world.mr.find_workspace_for_path(Path::new(&asked.file)).is_some_and(|ws| ws.has_links()) {
        return;
    }
    let real = canonicalize_cached(Path::new(&asked.file));
    places::rename_documents(value, &|uri| {
        let file = uri_to_path(uri);
        let open = || world.ov.get(&file).filter(|open| open.file_path != file).map(|open| open.uri.clone());
        if file == asked.file || canonicalize_cached(Path::new(&file)) != real {
            open()
        } else {
            Some(asked.uri.clone())
        }
    });
}

/// The question `msg` about the text that was indexed of the file asked about. Where that text does not have the place, the question is
/// about the item that the name there stands for. `None` when it is new too.
fn in_index(msg: &Value, asked: &Asked, files: &Files, world: &World<'_>) -> Option<Value> {
    let moved = files.get(&asked.file)?;
    if let Some(at) = asked.at {
        return kept(asked, at, moved, world.ov).map(|at| about(msg, &asked.uri, at)).or_else(|| {
            let (file, at) = named(asked, at, files, world)?;
            Some(about(msg, &path_to_uri(&file), at))
        });
    }
    moved_items::about_item(msg, asked, moved, files, world)
}

/// The place of the indexed text that the one asked about was: its line did not change, nor what its name stands for by an import.
fn kept(asked: &Asked, at: Place, moved: &Moved, ov: &OverlayManager) -> Option<Place> {
    let open = ov.get(&asked.file)?;
    let line = moved.line_before(at.0)?;
    (moved.is_same() || !open.imports_changed_at(at.0 + 1, open.utf16_col_to_char_col(at.0 + 1, at.1))).then_some((line, at.1))
}

fn line_start(text: &str, line: u32) -> usize {
    text.split_inclusive('\n').take(line as usize).map(str::len).sum()
}

/// The byte of `at` in `text`.
fn byte_at(text: &str, at: Place) -> usize {
    let start = line_start(text, at.0);
    start + byte_of(text[start..].lines().next().unwrap_or_default(), at.1)
}

/// The byte that `place` starts at in `text`, the file it is in.
fn byte_of_place(text: &str, place: &LiveLocation) -> usize {
    let start = line_start(text, place.line - 1);
    start + byte_of_col(text[start..].lines().next().unwrap_or_default(), place.col)
}

/// The file and the place in it, as they were indexed, of the item that the name asked about stands for.
fn named(asked: &Asked, at: Place, files: &Files, world: &World<'_>) -> Option<(String, Place)> {
    let texts = Texts { ws: world.mr.find_workspace_for_path(Path::new(&asked.file))?, now: world.ov, files };
    let def = given::item_now(asked, (at, &files.get(&asked.file)?.now), &texts)?.ok()?;
    Some(in_macros::place_to_ask(texts.ws, &def, &mut of_index(files)))
}

/// A converter for places in the texts that were indexed.
fn of_index(files: &Files) -> PositionConverter {
    PositionConverter::with_texts(files.iter().map(|(file, moved)| (file.clone(), moved.indexed.clone())))
}
