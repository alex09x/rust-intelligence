/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Answers in the crates that are known by their texts alone ([`TextCrates`]), for want of an index: the uses, the implementations and the callers there,
//! and what is asked from one of them. A place whose name the texts do not tell for certain is in no answer.

use super::found::{starts, Found};
use super::given::item_before;
use super::givers::{names_given, names_in_index};
use super::in_macros::place_to_ask;
use super::possible::Gaps;
use super::target::{Item, Target};
use super::text_crates::TextCrates;
use super::typed::{name_of, Texts, Uses};
use super::uses::{has_self, is_external, is_keyword, text_of, uri_of};
use super::uses_left_out::Left;
use super::without_index::{is_seen_elsewhere, item_at, name_to_look_for};
use super::{about, byte_at, byte_of_place, edited, of_index, Asked, Files, Handler, IndexView, Place, World};
use crate::live::LiveLocation;
use crate::lsp::error::LspResult;
use crate::lsp::in_threads::in_threads;
use crate::lsp::position_converter::{Moved, OnDisk};
use ridx_format::{raw_names, WorkspaceIndex};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// What was asked in the code of such a crate.
pub(super) enum There {
    /// Something of a crate that has an index: the question about it there.
    Indexed(Value),
    /// Something that a text declares.
    New(LiveLocation),
}

impl There {
    /// Whether it is the question `msg` itself.
    pub fn is_asked(&self, msg: &Value) -> bool {
        matches!(self, Self::Indexed(question) if question["params"] == msg["params"])
    }
}

impl IndexView {
    /// The crates of `ws` that are known by their texts alone, if there are any.
    pub(super) fn text_crates(&mut self, ws: &WorkspaceIndex, world: &World<'_>) -> Option<Arc<TextCrates>> {
        self.text_crates.of(ws, world.ov)
    }

    /// What `msg` asks about, when it is in code of such a crate. `None` where no text tells, where the index has the same, for an item of a library, and
    /// for a variable: its text alone has that.
    pub(super) fn asked_by_text(&mut self, msg: &Value, world: &mut World<'_>) -> Option<There> {
        let asked = Asked::of(msg);
        let at = asked.at?;
        let ws = world.mr.find_workspace_for_path(Path::new(&asked.file))?;
        let text = text_of(&asked, world);
        if !self.text_crates.can_be_asked(ws, world.ov, (&asked.file, &text), byte_at(&text, at)) {
            return None;
        }
        let of = self.text_crates(ws, world)?;
        let mut files = edited(world.mr, world.ov);
        let moved = of.moved(&asked.file, files.get(&asked.file).map(|moved| &**moved)).filter(|moved| moved.is_read_anew(at.0))?;
        files.insert(asked.file.clone(), Arc::new(moved));
        let word = raw_names::token_at(&text, byte_at(&text, at)).filter(|word| !is_keyword(&text[word.clone()]))?;
        let texts = Texts { ws, now: world.ov, files: &files };
        match texts.named_at(&asked.file, &text, word.start)? {
            // Where a library declares an item no uses are found.
            Ok(def) if is_external(ws, &Ok(def.clone())) || texts.is_indexed_as(&asked.file, word.start, &def) => None,
            Ok(def) => is_seen_elsewhere(def.kind).then(|| {
                // The question is about the texts of now, and the index can have the item on another line.
                let of_index = place_to_ask(ws, &def, &mut of_index(&files));
                let (file, at) = texts.now_of(&def, of_index.clone()).unwrap_or(of_index);
                There::Indexed(about(msg, &uri_of(&file, world.ov), at))
            }),
            Err(place) => is_seen_elsewhere(texts.new_at(place.clone()).kind).then_some(There::New(place)),
        }
    }

    /// The answer of `handler` to a question about the uses of a name, as [`Self::all_uses`] has it, with those in such crates.
    pub(super) fn all_uses_and_by_text(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        let asked = Asked::of(msg);
        let of = world.mr.find_workspace_for_path(Path::new(&asked.file)).and_then(|ws| Some((ws, self.text_crates(ws, &world)?)));
        let Some((ws, of)) = of else { return self.all_uses(msg, world, handler, &mut Left::default()) };
        let is_highlight = msg["method"] == "textDocument/documentHighlight";
        if is_highlight && of.text(&asked.file).is_none() {
            return self.all_uses(msg, world, handler, &mut Left::default());
        }
        let there = self.asked_by_text(msg, &mut world);
        let mut of_index = |question: &Value| {
            let world = World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv };
            self.all_uses(question, world, handler, &mut Left::default())
        };
        let known = match &there {
            // Of an item of another file the index has the uses in that one.
            Some(There::Indexed(question)) if is_highlight && Asked::of(question).file != asked.file => json!([]),
            Some(There::New(_)) if is_highlight => json!([]),
            Some(There::Indexed(question)) => of_index(question)?,
            // What a new text of a crate with an index declares has uses there.
            Some(There::New(place)) if of.text(&name_of(&place.file)).is_none() => {
                let file = name_of(&place.file);
                let text = Texts { ws, now: world.ov, files: &Files::new() }.text_now(&file).unwrap_or_default().into_owned();
                let at = super::givers::place_in(&text, byte_of_place(&text, place));
                self.all_uses(&about(msg, &uri_of(&file, world.ov), at), World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler, &mut Left::default())?
            }
            Some(There::New(_)) => json!([]),
            None => of_index(msg)?,
        };
        self.add_by_text(msg, (ws, &of), there, known, &mut world)
    }

    /// Adds to `known` the uses in the texts of `of` of what `msg` asks about.
    fn add_by_text(&mut self, msg: &Value, (ws, of): (&WorkspaceIndex, &Arc<TextCrates>), there: Option<There>, known: Value, world: &mut World<'_>) -> LspResult<Value> {
        let asked = Asked::of(msg);
        let (text, mut files, Some(at)) = (text_of(&asked, world), edited(world.mr, world.ov), asked.at) else { return Ok(known) };
        let Some(word) = raw_names::token_at(&text, byte_at(&text, at)) else { return Ok(known) };
        let place = (at, &*text, word.start);
        if of.text(&asked.file).is_some() {
            add_text(of, &asked.file, &mut files, |moved| moved.is_read_anew(at.0));
        }
        let texts = Texts { ws, now: world.ov, files: &files };
        let Some(written) = name_to_look_for(&asked, place, &texts, &text[word]).filter(|name| !is_keyword(name)) else { return Ok(known) };
        // Highlights that the text is asked for have none of the index: the lines that stayed are read too, which the index still knows.
        let is_whole = there.is_some() && msg["method"] == "textDocument/documentHighlight";
        let item = match there {
            Some(There::New(place)) => Some(Err(place)),
            _ => item_at(&asked, place, &texts, false),
        };
        let kind = |item: &Item<'_>| item.as_ref().map_or_else(|place| texts.new_at(place.clone()).kind, |def| def.kind);
        let Some(item) = item.filter(|item| is_seen_elsewhere(kind(item)) && !is_external(ws, item)) else { return Ok(known) };
        let (kind, own) = (kind(&item), texts.name_of(&item));
        // By the number that it has in the index: its texts are not the ones with all files.
        let number = item.as_ref().ok().and_then(|def| ws.number_of(def));
        let own = std::iter::once(written.clone()).chain(own).collect();
        let mut names = all_names(of, &texts, &item, own);
        let place = item.err();
        // Highlights are asked for wherever the cursor rests, and are of one file.
        let is_told = msg["method"] == "textDocument/references";
        self.possible.begin(&written);
        add_texts(of, &names, &mut files);
        let texts = Texts { ws, now: world.ov, files: &files };
        let target = match number.and_then(|(unit, number)| ws.definition_by_number(unit, number)) {
            Some(def) => {
                let items = ws.items_of_references(&def);
                Target::Indexed(def, HashSet::new(), Some(items))
            }
            None => match place {
                Some(place) => Target::New(texts.new_at(place)),
                None => return Ok(known),
            },
        };
        let gaps = is_told.then(|| Gaps::new(&texts, of, &target));
        let mut found = Found::new(msg, known);
        let is_there = |file: &str| files.get(file).is_some_and(|moved| moved.by_text.is_some()) && found.is_about(file, &asked);
        names.extend(has_self(kind).then(|| "Self".to_string()));
        // A thread has a converter for all of its files.
        let (free, mut conv) = (Mutex::new(Vec::new()), of_index(&files));
        let told_in = |&(file, moved): &(&String, &Arc<Moved>)| {
            let mut conv = free.lock().unwrap_or_else(|e| e.into_inner()).pop().unwrap_or_else(|| conv.with_same_texts());
            // Each name is looked for in the same tree.
            let _parsed = moved.parsed(file);
            let told = names.iter().map(|name| {
                let mut told = Uses { texts, name, target: &target }.told(file, moved, |line, _| is_whole || moved.is_read_anew(line), &mut conv);
                // A name behind `as` is no use.
                told.retain(|((start, _), _)| item_before(&moved.now, *start).is_none());
                told
            });
            let told: Vec<_> = told.collect();
            free.lock().unwrap_or_else(|e| e.into_inner()).push(conv);
            told
        };
        let there: Vec<_> = files.iter().filter(|(file, _)| is_there(file)).collect();
        for (&(file, moved), told) in there.iter().zip(in_threads(&there, told_in)) {
            for (name, told) in names.iter().zip(told) {
                if let Some(gaps) = &gaps {
                    self.possible.add(&texts, gaps, (file, moved, name), &told);
                }
                found.take_out(file, &told);
                found.add((file, &uri_of(file, world.ov), moved), kind, name, told)?;
            }
        }
        if let Some(gaps) = &gaps {
            let told = &mut |file: &str, moved: &Moved, name: &str| Uses { texts, name, target: &target }.told(file, moved, |_, _| true, &mut conv);
            self.possible.add_unnamed(&texts, gaps, world, &names, told);
            let mut known = HashSet::new();
            starts(&found.value, &asked.uri, &mut known);
            self.possible.without(&known);
        }
        Ok(found.value)
    }

    /// The question that has the answer to `msg`, one about what is shown at a name in the code of such a crate, and the range of the name.
    pub(in crate::lsp) fn hover_by_text(&mut self, msg: &Value, mut world: World<'_>) -> Option<(Value, Value)> {
        let Some(There::Indexed(question)) = self.asked_by_text(msg, &mut world) else { return None };
        let asked = Asked::of(msg);
        let text = text_of(&asked, &mut world);
        let name = raw_names::token_at(&text, byte_at(&text, asked.at?))?;
        Some((question, super::places::range(super::givers::place_in(&text, name.start), super::givers::place_in(&text, name.end))))
    }

    /// What the name asked about leads to, when `msg` is a question about the definition in the code of such a crate.
    pub(in crate::lsp) fn definition_by_text(&mut self, msg: &Value, mut world: World<'_>) -> Option<Value> {
        let answer = |file: &str, start: Place, end: Place, world: &World<'_>| json!({ "uri": uri_of(file, world.ov), "range": super::places::range(start, end) });
        match self.asked_by_text(msg, &mut world)? {
            There::Indexed(question) => {
                let (of, mut at) = (Asked::of(&question), Asked::of(&question).at?);
                // The question has the place of the index in a file that is not open.
                let ws = world.mr.find_workspace_for_path(Path::new(&of.file)).filter(|_| world.ov.get(&of.file).is_none());
                if let Some(OnDisk::Moved(moved)) = ws.map(|ws| world.conv.on_disk(ws, &of.file)) {
                    at = moved.kept((at, at)).or_else(|| moved.name_now(at))?.0;
                }
                let text = text_of(&of, &mut world);
                let name = raw_names::token_at(&text, byte_at(&text, at))?;
                Some(answer(&of.file, super::givers::place_in(&text, name.start), super::givers::place_in(&text, name.end), &world))
            }
            There::New(place) => {
                let file = name_of(&place.file);
                let ws = world.mr.find_workspace_for_path(Path::new(&file))?;
                let text = Texts { ws, now: world.ov, files: &Files::new() }.text_now(&file)?.into_owned();
                let at = |line: u32, col: u32| super::givers::place_in(&text, byte_of_place(&text, &LiveLocation { line, col, ..place.clone() }));
                Some(answer(&file, at(place.line, place.col), at(place.end_line, place.end_col), &world))
            }
        }
    }
}

/// Adds to `files` the texts of such crates that can implement what `msg` asks about: with the name of the trait or the type.
pub(super) fn add_implementing(of: &Arc<TextCrates>, asked: &Asked, text: &str, ws: &WorkspaceIndex, files: &mut Files, world: &World<'_>) {
    let Some(at) = asked.at else { return };
    add_text(of, &asked.file, files, |moved| moved.is_read_anew(at.0));
    let texts = Texts { ws, now: world.ov, files };
    let item = raw_names::token_at(text, byte_at(text, at)).and_then(|name| item_at(asked, (at, text, name.start), &texts, false));
    let of_trait = |item: &Item<'_>| texts.of_trait(item.as_ref().err()?);
    let item = item.map(|item| of_trait(&item).unwrap_or(item));
    if let Some((of_item, name)) = item.and_then(|item| texts.implemented_name(item)) {
        let names = all_names(of, &texts, &of_item, BTreeSet::from([name]));
        add_texts(of, &names, files);
    }
}

/// `names`, those of `item`, with the ones that a `use … as` gives it: in the crates of the index, in new text, and in the texts of `of`.
fn all_names(of: &Arc<TextCrates>, texts: &Texts<'_>, item: &Item<'_>, mut names: BTreeSet<String>) -> BTreeSet<String> {
    let (mut conv, target) = (of_index(texts.files), texts.target_of(item.clone()));
    if let Ok(def) = item {
        names.extend(names_in_index(texts.ws, def, &mut conv));
    }
    for (file, moved) in texts.files.iter().filter(|(_, moved)| moved.by_text.is_none()) {
        names.extend(names_given(*texts, &target, (file, &moved.now), &mut conv));
    }
    of.with_aliases(names)
}

/// Adds the text that `of` has of `file` to `files`, when `is_it` takes it.
pub(super) fn add_text(of: &Arc<TextCrates>, file: &str, files: &mut Files, is_it: impl Fn(&Moved) -> bool) {
    let moved = of.moved(file, files.get(file).map(|moved| &**moved)).filter(is_it);
    files.extend(moved.map(|moved| (file.to_string(), Arc::new(moved))));
}

/// Adds those that have one of `names`.
pub(super) fn add_texts(of: &Arc<TextCrates>, names: &BTreeSet<String>, files: &mut Files) {
    let has_name = |file: &&String| of.text(file).is_some_and(|text| names.iter().any(|name| raw_names::places(text, name).next().is_some()));
    for file in of.files().filter(has_name) {
        add_text(of, file, files, |_| true);
    }
}
