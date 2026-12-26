/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Items that are on other lines of their file than when it was indexed. A comparison of the two texts finds the lines that stayed, and takes
//! an item that was moved for a new one. The live layer knows it by its number.

use super::places::{byte_of, byte_of_col, character_of, place_at, range, span, Place, Span, Walk};
use super::typed::{file_of, name_of, Texts};
use super::{byte_at, named, Asked, Files, World};
use crate::live::LiveLocation;
use crate::lsp::navigation::live_db_for;
use crate::lsp::position_converter::Moved;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use ridx_format::ResolvedDefinition;
use serde_json::{json, Map, Value};
use std::path::Path;

impl Texts<'_> {
    /// Where the text of now has the name of `def`, an item of a file that was edited.
    pub fn declared_now(&self, def: &ResolvedDefinition<'_>) -> Option<Span> {
        self.name_now(&def.resolved_path(), (def.start_line, def.start_col), self.ws.number_of(def))
    }

    /// Where the text of now has the name of `def` that starts at `start` of the indexed text of `file`.
    pub fn now_of(&self, def: &ResolvedDefinition<'_>, (file, start): (String, Place)) -> Option<(String, Place)> {
        let Some(moved) = self.files.get(&file) else { return Some((file, start)) };
        let (start, _) = moved.kept((start, start)).or_else(|| self.declared_now(def)).or_else(|| moved.name_now(start))?;
        Some((file, start))
    }

    /// The same as [`Self::declared_now`] for an item of any file.
    pub fn place_now(&self, def: &ResolvedDefinition<'_>) -> Option<LiveLocation> {
        let (file, at) = (def.resolved_path(), (def.start_line, def.start_col));
        if self.files.contains_key(&file_of(def)) {
            return live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).place_now(self.ws, file, at, self.ws.number_of(def), Some(self.now));
        }
        Some(LiveLocation { file, line: at.0, col: at.1, end_line: def.end_line, end_col: def.end_col, live: false })
    }

    /// Where the text of now has the name that the indexed text of `file` has at a line and a column from 1, that of the definition `def`.
    fn name_now(&self, file: &Path, at: (u32, u32), def: Option<(usize, u32)>) -> Option<Span> {
        let place = live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).place_now(self.ws, file, at, def, Some(self.now))?;
        let line = self.files.get(&name_of(&place.file))?.now.lines().nth(place.line as usize - 1)?;
        let character = |col: u32| character_of(line, byte_of_col(line, col));
        Some(((place.line - 1, character(place.col)), (place.line - 1, character(place.end_col))))
    }

    /// The same for the name that the indexed text of the document `uri` has at `at`: that of an item, or of the type of an `impl`.
    pub fn item_now(&self, uri: &str, at: Place) -> Option<Span> {
        let file = uri_to_path(uri);
        let line = self.files.get(&file)?.indexed.lines().nth(at.0 as usize)?;
        let at = (at.0 + 1, line[..byte_of(line, at.1)].chars().count() as u32 + 1);
        let def = self.ws.find_definition_at(&file, at.0, at.1).filter(|def| (def.start_line, def.start_col) == at);
        self.name_now(Path::new(&file), at, def.and_then(|def| self.ws.number_of(&def)))
    }
}

impl Walk<'_> {
    /// `item`, which an answer has in the document `uri`, with the places that it has now, when its name is on none of the lines that stayed.
    pub fn item(&self, item: &Map<String, Value>, uri: &str) -> Option<Value> {
        let whole = span(item.get("range")?)?;
        let name = item.get("selectionRange").and_then(span).unwrap_or(whole);
        let moved = (self.moved)(uri).filter(|moved| moved.kept(name).is_none())?;
        let now = (self.declared)(uri, name.0)?;
        let whole = if whole == name { now } else { item_around(&moved.now, now.0).unwrap_or(now) };
        let mut item = item.clone();
        item.insert("range".into(), range(whole.0, whole.1));
        if let Some(name) = item.get_mut("selectionRange") {
            *name = range(now.0, now.1);
        }
        Some(Value::Object(item))
    }
}

/// The item of `text` whose name starts at `name`.
fn item_around(text: &str, name: Place) -> Option<Span> {
    let tree = ridx_syntax::parse(text);
    let item = tree.ancestors(tree.covering(byte_at(text, name))).find(|&node| tree.kind(node).is_item())?;
    let bytes = tree.range(item);
    Some((place_at(text, bytes.start), place_at(text, bytes.end)))
}

/// The question `msg` about an item, that of a hierarchy or of a code lens, at the place where the index has it. `None` for a new one.
pub(super) fn about_item(msg: &Value, asked: &Asked, moved: &Moved, files: &Files, world: &World<'_>) -> Option<Value> {
    let before = |start: Place| match moved.line_before(start.0) {
        Some(line) => Some((asked.uri.clone(), (line, start.1))),
        None => {
            let (file, at) = named(asked, start, files, world).or_else(|| Some((asked.file.clone(), moved.name_before(start)?.0)))?;
            Some((if file == asked.file { asked.uri.clone() } else { path_to_uri(&file) }, at))
        }
    };
    let (mut msg, item) = (msg.clone(), &msg["params"]["item"]);
    if item.is_object() {
        let (start, end) = span(&item["selectionRange"]).or_else(|| span(&item["range"]))?;
        let (uri, at) = before(start)?;
        let name = range(at, (at.0, at.1 + end.1.saturating_sub(start.1)));
        for (key, value) in [("uri", json!(uri)), ("range", name.clone()), ("selectionRange", name)] {
            msg["params"]["item"][key] = value;
        }
        return Some(msg);
    }
    // A code lens has the line and the column of its item, from 1.
    let data = &msg["params"]["data"];
    let (line, col) = ((data["line"].as_u64()? as u32).checked_sub(1)?, data["character"].as_u64().unwrap_or(1) as u32);
    let text = moved.now.lines().nth(line as usize)?;
    let (_, at) = before((line, character_of(text, byte_of_col(text, col)))).filter(|(uri, _)| *uri == asked.uri)?;
    let text = moved.indexed.lines().nth(at.0 as usize)?;
    let col = text[..byte_of(text, at.1)].chars().count() + 1;
    msg["params"]["range"] = range(at, at);
    (msg["params"]["data"]["line"], msg["params"]["data"]["character"]) = (json!(at.0 + 1), json!(col));
    Some(msg)
}
