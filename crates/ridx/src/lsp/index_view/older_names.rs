/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Renames in crates that the index has by an older text, and in those whose tests it lacks: what the texts tell of the names there.

use super::by_text::{ByText, Told as ByTextTold};
use super::found::{starts, Found};
use super::given::only_by;
use super::givers::{place_in, text_of as text_of_file, Givers};
use super::possible::{Gaps, Possible};
use super::target::{Item, Target};
use super::text_crates::{Beside, TextCrates};
use super::typed::{Same, Texts, Told, Uses};
use super::uses::{is_keyword, text_of, uri_of};
use super::with_text_crates::add_text;
use super::without_index::{is_seen_elsewhere, item_at, list_places, name_to_look_for, own_name};
use super::{byte_at, edited, of_index, Asked, IndexView, World};
use crate::lsp::editing::alias_names::Parsed;
use crate::lsp::error::{LspError, LspResult};
use ridx_format::raw_names;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

impl IndexView {
    /// `answer`, that to the rename `msg`, with what the texts tell of crates that the index has by an older text.
    pub(super) fn with_older(&mut self, msg: &Value, answer: Value, world: &mut World<'_>) -> LspResult<Value> {
        let asked = Asked::of(msg);
        let Some((ws, at)) = world.mr.find_workspace_for_path(Path::new(&asked.file)).zip(asked.at) else { return Ok(answer) };
        let Some(of) = self.text_crates(ws, world) else { return Ok(answer) };
        let (text, mut files) = (text_of(&asked, world), edited(world.mr, world.ov));
        let Some(word) = raw_names::token_at(&text, byte_at(&text, at)) else { return Ok(answer) };
        let place = (at, &*text, word.start);
        add_text(&of, &asked.file, &mut files, |moved| moved.is_read_anew(at.0));
        let texts = Texts { ws, now: world.ov, files: &files };
        let Some(name) = name_to_look_for(&asked, place, &texts, &text[word]).filter(|name| !is_keyword(name)) else { return Ok(answer) };
        let Some(item) = item_at(&asked, place, &texts, true) else { return Ok(answer) };
        let number = item.as_ref().ok().and_then(|def| ws.number_of(def));
        let has_name = |file: &&String| of.text(file).is_some_and(|text| raw_names::places(text, &name).next().is_some());
        let older: Vec<&String> = of.files().filter(|file| of.beside(file) == Beside::Older).filter(has_name).collect();
        check_builds(&of, &texts, &item, &name)?;
        if older.is_empty() {
            return Ok(answer);
        }
        let item = item.err();
        older.iter().for_each(|file| add_text(&of, file, &mut files, |_| true));
        let texts = Texts { ws, now: world.ov, files: &files };
        let target = match (number.and_then(|(unit, number)| ws.definition_by_number(unit, number)), item) {
            (Some(def), _) if is_seen_elsewhere(def.kind) => {
                let items = ws.items_of_rename(&def);
                Target::Indexed(def, HashSet::new(), Some(items))
            }
            (None, Some(place)) if is_seen_elsewhere(texts.new_at(place.clone()).kind) => Target::New(texts.new_at(place)),
            _ => return Ok(answer),
        };
        let (kind, own) = match &target {
            Target::Indexed(def, ..) => (def.kind, Some(own_name(def).to_string())),
            Target::New(new) => (new.kind, texts.name_of(&Err(new.place.clone()))),
        };
        let (mut conv, mut found, mut renamed) = (of_index(&files), Found::new(msg, answer), HashSet::new());
        starts(&found.value, &asked.uri, &mut renamed);
        let is_given = own.is_some_and(|own| !raw_names::is_token_of(&name, &own));
        let givers = is_given.then(|| Givers::of(texts, &target, &name, &mut conv));
        let (gaps, mut possible) = (Gaps::new(&texts, &of, &target), Possible::default());
        for file in older {
            let Some(moved) = files.get(file).filter(|moved| moved.by_text.is_some()) else { continue };
            let mut told = Uses { texts, name: &name, target: &target }.told(file, moved, |line, _| moved.is_read_anew(line), &mut conv);
            match &givers {
                Some(givers) => only_by(givers, (file, &moved.now), &mut told, |giver| renamed.contains(&(giver.file.clone(), giver.now))),
                None => without_given(&moved.now, &name, &mut told),
            }
            found.take_out(file, &told);
            possible.add(&texts, &gaps, (file, moved, &name), &told);
            told.retain(|(_, same)| *same == Same::Yes);
            found.add((file, &uri_of(file, world.ov), moved), kind, &name, told)?;
        }
        renamed.clear();
        starts(&found.value, &asked.uri, &mut renamed);
        possible.without(&renamed);
        let mut left: Vec<(String, u32)> = possible.starts().map(|(file, start)| (file, start.0 + 1)).collect();
        left.dedup();
        if !left.is_empty() {
            let places = list_places(ws, &left);
            self.messages.push(format!("Some places were not renamed. The index has an older text of the code, and `{name}` may be the same there: {places}."));
        }
        Ok(found.value)
    }
}

/// An error when `name` stands for `item` in one of the two builds of a library, with its tests or without them, and for something else in the other one: that
/// would not compile with the new name. The index has the library alone. With one for both the items are renamed together.
fn check_builds(of: &TextCrates, texts: &Texts<'_>, item: &Item<'_>, name: &str) -> LspResult<()> {
    let by_text = ByText { texts: *texts, of };
    for file in of.files().filter(|file| of.beside(file) == Beside::Crate) {
        let Some(text) = of.text(file) else { continue };
        let at: Vec<usize> = raw_names::places(text, name).map(|place| place.start).collect();
        let is_it = |told: &ByTextTold<'_>| matches!(told, ByTextTold::One(one) if by_text.is_same(one, item));
        if at.is_empty() {
            continue;
        }
        let told = by_text.items_in_each(file, &at);
        let other = at.iter().zip(told).find(|(_, each)| each.as_ref().is_some_and(|each| each.iter().any(is_it)));
        if let Some((&at, _)) = other {
            let line = place_in(text, at).0 + 1;
            let why = format!("in line {line} of {file} it is something else for the tests, which have no index");
            return Err(LspError::request_failed(format!("Cannot rename `{name}`: {why}")));
        }
    }
    Ok(())
}

/// Takes those out of `told`, places of the name `name` in `text`, that have it by a `use … as` in the text: they stay as they are when the item gets another name.
pub(super) fn without_given(text: &str, name: &str, told: &mut Told) {
    let text = text_of_file(text);
    let parsed = Parsed::new(&text);
    let is_given = |at: usize| {
        let is_alias = parsed.imports.iter().any(|import| import.leaf.alias.as_ref().is_some_and(|alias| alias.start == at));
        let is_path = || parsed.names_to(at).0.len() > 1;
        is_alias || !is_path() && parsed.closest_imports(name, at).first().is_some_and(|import| import.leaf.alias.is_some())
    };
    told.retain(|((start, _), _)| !is_given(byte_at(&text.text, *start)));
}
