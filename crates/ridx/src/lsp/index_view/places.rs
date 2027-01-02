/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Places of one text of a file in another: lines from 0 and UTF-16 columns, as the protocol has them.

use crate::lsp::position_converter::Moved;
use ridx_format::raw_names;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub(super) type Place = (u32, u32);
/// Where something starts and ends.
pub(super) type Span = (Place, Place);

pub(super) fn place(value: &Value) -> Option<Place> {
    let number = |key: &str| value.get(key)?.as_u64().and_then(|n| u32::try_from(n).ok());
    let is_place = value.as_object().is_some_and(|object| object.len() == 2);
    is_place.then_some((number("line")?, number("character")?))
}

pub(super) fn position((line, character): Place) -> Value {
    json!({ "line": line, "character": character })
}

pub(super) fn range(start: Place, end: Place) -> Value {
    json!({ "start": position(start), "end": position(end) })
}

pub(super) fn span(value: &Value) -> Option<(Place, Place)> {
    Some((place(value.get("start")?)?, place(value.get("end")?)?))
}

/// The byte of a UTF-16 column in `line`.
pub(super) fn byte_of(line: &str, character: u32) -> usize {
    let mut units = 0;
    for (at, c) in line.char_indices() {
        if units >= character {
            return at;
        }
        units += c.len_utf16() as u32;
    }
    line.len()
}

/// The byte of a column in characters, from 1, in `line`.
pub(super) fn byte_of_col(line: &str, col: u32) -> usize {
    line.char_indices().nth((col as usize).saturating_sub(1)).map_or(line.len(), |(at, _)| at)
}

/// The UTF-16 column of a byte in `line`.
pub(super) fn character_of(line: &str, byte: usize) -> u32 {
    line[..byte].encode_utf16().count() as u32
}

impl Moved {
    /// The line that `line` of the indexed text is now.
    pub fn line_now(&self, line: u32) -> Option<u32> {
        self.lines.to_live(line + 1).map(|line| line - 1)
    }

    /// The line of the indexed text that `line` was.
    pub fn line_before(&self, line: u32) -> Option<u32> {
        self.lines.to_baseline(line + 1).map(|line| line - 1)
    }

    /// Whether the index has nothing of the line `line` of now.
    pub fn is_new(&self, line: u32) -> bool {
        self.is_unindexed || self.line_before(line).is_none()
    }

    /// Whether such a line has the name `name`.
    pub fn has_new(&self, name: &str) -> bool {
        self.now.lines().enumerate().any(|(number, line)| self.is_new(number as u32) && raw_names::places(line, name).next().is_some())
    }

    /// Where a span of the indexed text is now, when its lines did not change.
    pub fn kept(&self, (start, end): (Place, Place)) -> Option<(Place, Place)> {
        Some(((self.line_now(start.0)?, start.1), (self.line_now(end.0)?, end.1)))
    }

    fn near(&self, line: u32) -> u32 {
        self.lines.near_live(line + 1) - 1
    }

    /// Where a span of the indexed text is now. A name on a line that was changed is looked up in it.
    pub fn found(&self, (start, end): (Place, Place)) -> Option<(Place, Place)> {
        if let Some(kept) = self.kept((start, end)) {
            return Some(kept);
        }
        if start.0 != end.0 {
            return Some(((self.near(start.0), start.1), (self.near(end.0), end.1)));
        }
        let line = self.near(start.0);
        // A line that was there before, or was another one, is not what this one became.
        let is_it = self.line_before(line).is_none() && self.lines.near_baseline(line + 1) == start.0 + 1;
        let now = self.now.lines().nth(line as usize).filter(|_| is_it)?;
        let (from, to) = same_text(self.indexed.lines().nth(start.0 as usize)?, (start.1, end.1), now)?;
        Some(((line, from), (line, to)))
    }

    /// Where the name is now that starts at `start` of the indexed text.
    pub fn name_now(&self, start: Place) -> Option<(Place, Place)> {
        let name = name_at(self.indexed.lines().nth(start.0 as usize)?, start.1)?;
        self.found(((start.0, name.0), (start.0, name.1)))
    }

    /// Where the name was in the indexed text that starts at `start` now.
    pub fn name_before(&self, start: Place) -> Option<(Place, Place)> {
        self.before(start.0, name_at(self.now.lines().nth(start.0 as usize)?, start.1)?)
    }

    /// Where the text between the columns `span` of a line of now was in the indexed text.
    pub fn before(&self, line_now: u32, span: (u32, u32)) -> Option<(Place, Place)> {
        if let Some(line) = self.line_before(line_now) {
            return Some(((line, span.0), (line, span.1)));
        }
        let line = self.lines.near_baseline(line_now + 1) - 1;
        let is_it = self.line_now(line).is_none() && self.near(line) == line_now;
        let before = self.indexed.lines().nth(line as usize).filter(|_| is_it)?;
        let (from, to) = same_text(self.now.lines().nth(line_now as usize)?, span, before)?;
        Some(((line, from), (line, to)))
    }
}

fn name_at(line: &str, start: u32) -> Option<(u32, u32)> {
    let name = raw_names::token_at(line, byte_of(line, start))?;
    Some((character_of(line, name.start), character_of(line, name.end)))
}

/// Where `other` has what stands from `from` to `to` in `line`: the nearest place of that name or text.
fn same_text(line: &str, (from, to): (u32, u32), other: &str) -> Option<(u32, u32)> {
    let text = line.get(byte_of(line, from)..byte_of(line, to))?;
    if text.is_empty() {
        return Some((from, to));
    }
    let is_name = raw_names::token_at(text, 0) == Some(0..text.len());
    let names = is_name.then(|| raw_names::places(other, raw_names::of_token(text))).into_iter().flatten();
    let others = (!is_name).then(|| other.match_indices(text).map(|(at, _)| at..at + text.len())).into_iter().flatten();
    let places = names.chain(others).map(|place| (character_of(other, place.start), character_of(other, place.end)));
    places.min_by_key(|&(start, _)| start.abs_diff(from))
}

/// Takes the places of a message from one text of the files to another.
pub(super) struct Walk<'a> {
    /// The document of the places that name none.
    pub uri: &'a str,
    pub moved: &'a dyn Fn(&str) -> Option<&'a Moved>,
    /// Whether what stands on a line that was changed is left out.
    pub is_strict: bool,
    /// Where the text of now has the name that starts at a place of the indexed text of a document: see
    /// [`Texts::item_now`](super::typed::Texts::item_now), for an answer with items.
    pub declared: &'a dyn Fn(&str, Place) -> Option<Span>,
}

/// For a [`Walk`] over places that are no items.
pub(super) fn nowhere(_: &str, _: Place) -> Option<Span> {
    None
}

impl Walk<'_> {
    /// `None` when a place in `value` is gone. In a list, only what has such a place is left out.
    pub fn walk(&self, value: &Value) -> Option<Value> {
        self.walk_in(value, self.uri)
    }

    fn walk_in(&self, value: &Value, uri: &str) -> Option<Value> {
        self.walk_as(value, uri, self.is_strict)
    }

    fn walk_as(&self, value: &Value, uri: &str, is_strict: bool) -> Option<Value> {
        let object = match value {
            Value::Array(items) => return Some(Value::Array(items.iter().filter_map(|item| self.walk_as(item, uri, is_strict)).collect())),
            Value::Object(object) => object,
            _ => return Some(value.clone()),
        };
        if let Some(found) = span(value) {
            let Some(moved) = (self.moved)(uri) else { return Some(value.clone()) };
            let (start, end) = if is_strict { moved.kept(found)? } else { moved.found(found)? };
            return Some(range(start, end));
        }
        if let Some((line, character)) = place(value) {
            let Some(moved) = (self.moved)(uri) else { return Some(value.clone()) };
            return Some(position((moved.line_now(line).unwrap_or_else(|| moved.near(line)), character)));
        }
        let own = object.get("uri").and_then(Value::as_str);
        if let Some(item) = own.and_then(|uri| self.item(object, uri)) {
            return Some(item);
        }
        let uri = own.or_else(|| ["textDocument", "from", "data"].iter().find_map(|key| object.get(*key)?.get("uri")?.as_str())).unwrap_or(uri);
        let is_edit = |value: &Value| value.as_array().is_none_or(|edits| !edits.is_empty());
        let mut all = Map::with_capacity(object.len());
        for (key, value) in object {
            let moved = match value.as_object().filter(|_| key == "changes") {
                // The edits of each document.
                Some(changes) => Value::Object(changes.iter().filter_map(|(uri, edits)| Some((uri.clone(), self.walk_in(edits, uri).filter(is_edit)?))).collect()),
                // The calls on lines that were changed are looked for in the text of now.
                None => self.walk_as(value, uri, is_strict || key == "fromRanges")?,
            };
            // A client can take a document without edits for one that is there.
            if key == "edits" && !is_edit(&moved) {
                return None;
            }
            all.insert(key.clone(), moved);
        }
        Some(Value::Object(all))
    }
}

/// The place of byte `at` in `text`.
pub(super) fn place_at(text: &str, at: usize) -> Place {
    let start = text[..at].rfind('\n').map_or(0, |end| end + 1);
    (text[..start].matches('\n').count() as u32, character_of(&text[start..], at - start))
}

/// The places of the bytes `all` in `text`, which is gone through once.
pub(super) fn places_at(text: &str, all: impl Iterator<Item = usize>) -> HashSet<Place> {
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1)).collect();
    let place = |at: usize| {
        let line = starts.partition_point(|&start| start <= at) - 1;
        (line as u32, character_of(&text[starts[line]..], at - starts[line]))
    };
    all.map(place).collect()
}

/// Gives the documents that `value` names other names, where `new` has one.
pub(super) fn rename_documents(value: &mut Value, new: &impl Fn(&str) -> Option<String>) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| rename_documents(item, new)),
        Value::Object(object) => {
            for (key, value) in object.iter_mut() {
                match (key.as_str(), value) {
                    ("uri" | "targetUri", Value::String(uri)) => *uri = new(uri).unwrap_or(std::mem::take(uri)),
                    ("changes", Value::Object(changes)) => {
                        for (uri, edits) in std::mem::take(changes) {
                            let document = changes.entry(new(&uri).unwrap_or(uri)).or_insert_with(|| json!([]));
                            document.as_array_mut().into_iter().for_each(|all| all.extend(edits.as_array().into_iter().flatten().cloned()));
                        }
                    }
                    (_, value) => rename_documents(value, new),
                }
            }
        }
        _ => {}
    }
}

/// Every document that a message names.
pub(super) fn documents(value: &Value, all: &mut std::collections::BTreeSet<String>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| documents(item, all)),
        Value::Object(object) => {
            for (key, value) in object {
                match value.as_str().filter(|_| key == "uri") {
                    Some(uri) if !all.contains(uri) => _ = all.insert(uri.to_string()),
                    Some(_) => {}
                    None => {
                        if let Some(changes) = value.as_object().filter(|_| key == "changes") {
                            all.extend(changes.keys().cloned());
                        }
                        documents(value, all);
                    }
                }
            }
        }
        _ => {}
    }
}
