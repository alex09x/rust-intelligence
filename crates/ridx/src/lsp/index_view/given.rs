/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The rename of a name in new text that a `use … as` gives. When the index has the name too, the question is about a place of it there.
//! The uses of a new name are all in new text.

use super::found::{starts, Found};
use super::givers::{before, place_in, text_of, By, Giver, Givers};
use super::target::Item;
use super::typed::{Same, Texts, Told, Uses};
use super::uses::{is_keyword, is_nothing, uri_of};
use super::{about, byte_at, kept, of_index, Asked, Files, Handler, Place, World};
use crate::live::LiveLocation;
use crate::lsp::editing::alias_names::{not_given, Parsed};
use crate::lsp::editing::declared_files::{named_in, Module};
use crate::lsp::error::{LspError, LspResult};
use ridx_format::{raw_names, DefKind};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;

/// The name of the item in front of `as`, when the one at `at` of `text` stands behind it.
pub(super) fn item_before(text: &str, at: Place) -> Option<Place> {
    let word = raw_names::token_at(text, byte_at(text, at))?;
    if !text[..word.start].trim_end().ends_with("as") {
        return None;
    }
    let text = text_of(text);
    let parsed = Parsed::new(&text);
    let import = parsed.imports.iter().find(|import| import.leaf.alias.as_ref() == Some(&word))?;
    Some(place_in(&text.text, import.leaf.path.last()?.start))
}

/// What the name at `at` of `text`, the text of now, stands for, or declares. Behind `as` it is the item in front.
pub(super) fn item_now<'a>(asked: &Asked, (at, text): (Place, &str), texts: &Texts<'a>) -> Option<Item<'a>> {
    let byte = byte_at(text, item_before(text, at).unwrap_or(at));
    let by_text = || texts.target_at(&asked.file, text, byte).or_else(|| texts.declared(&asked.file, text, byte));
    texts.declared_in_library(&asked.file, text, byte).map(Ok).or_else(by_text)
}

/// Where the name asked about, in new text, is one that a `use … as` gives.
pub(super) enum Given {
    /// The index has the name too: the question about a place of it there.
    Indexed(Value),
    /// The `use` is new, and only new text has the name.
    New,
}

/// `None` when the name asked about is no such one, or its place has an indexed text. An error when it cannot be told which `use` gives it.
pub(super) fn given(msg: &Value, asked: &Asked, files: &Files, world: &World<'_>) -> LspResult<Option<Given>> {
    // The index has nothing of a file that it does not have, though the text of that is the same.
    let edited = asked.at.zip(files.get(&asked.file)).filter(|&(at, moved)| moved.is_unindexed || kept(asked, at, moved, world.ov).is_none());
    let Some(((at, moved), ws)) = edited.zip(world.mr.find_workspace_for_path(Path::new(&asked.file))) else { return Ok(None) };
    let text = text_of(&moved.now);
    let (Some(word), parsed) = (raw_names::token_at(&text.text, byte_at(&moved.now, at)), Parsed::new(&text)) else { return Ok(None) };
    let name = text.plain(&word);
    let behind_as = parsed.imports.iter().find(|import| import.leaf.alias.as_ref() == Some(&word));
    let closest = || parsed.closest_imports(name, word.start).into_iter().next().filter(|_| parsed.path_before(word.start).is_empty());
    let import = behind_as.or_else(closest);
    let by = |file: &str, place: Option<Place>| Ok(Some(place.map_or(Given::New, |place| Given::Indexed(about(msg, &uri_of(file, world.ov), place)))));
    if let Some(import) = import.filter(|import| import.leaf.alias.is_some()) {
        // `use made as made` gives nothing new.
        let is_own = import.leaf.path.last().is_some_and(|item| text.plain(item) == name);
        return if is_own { Ok(None) } else { by(&asked.file, before(moved, &text, import).filter(|_| !moved.is_unindexed)) };
    }

    let texts = Texts { ws, now: world.ov, files };
    let Some(item) = texts.target_at(&asked.file, &text.text, word.start) else { return Ok(None) };
    // `#[path = "other.rs"] mod name;`
    let leads_there = |module: &Module, to: &LiveLocation| module.name == name && module.paths.iter().any(|(path, _)| Path::new(path).file_name() == to.file.file_name());
    let has_line = |to: &LiveLocation| files.values().any(|moved| named_in(&moved.now).modules.iter().any(|all| all.last().is_some_and(|module| leads_there(module, to))));
    let is_declared = || item.as_ref().is_err_and(|place| place.is_file() && has_line(place));
    if is_keyword(name) || texts.name_of(&item).is_some_and(|own| raw_names::is_token_of(name, &own)) || is_declared() {
        return Ok(None);
    }
    let mut conv = of_index(files);
    if let Some(place) = import.filter(|_| !moved.is_unindexed).and_then(|import| Some(moved.name_before(place_in(&text.text, import.name()?.start))?.0)) {
        if ws.has_another_name_at(&asked.file, place.0 + 1, conv.utf16_col_to_char_col(&asked.file, place.0 + 1, place.1)) {
            return by(&asked.file, Some(place));
        }
    }
    // Another module has the name.
    let givers = Givers::of(texts, &texts.target_of(item), name, &mut conv);
    match givers.of_name(&asked.file, &parsed, word.start) {
        By::One(giver) => by(&giver.file, giver.before),
        By::Unknown if !givers.is_empty() => {
            let line = at.0 + 1;
            let why = format!("several `use … as {name}` give this name, and line {line} is not indexed yet");
            Err(LspError::request_failed(format!("Cannot rename `{name}`: {why}")))
        }
        _ => Err(LspError::request_failed(not_given(name))),
    }
}

/// A `use … as` in new text that the index has too.
pub(super) struct GivenNow<'a> {
    pub file: String,
    /// The place of the name behind `as`.
    pub name: (Place, Place),
    /// What it gives the name to now.
    pub item: Option<Item<'a>>,
}

/// The ones that gave the name `name` at one of `places` of the indexed texts.
pub(super) fn given_now<'a>(texts: &Texts<'a>, name: &str, places: &HashSet<(String, Place)>) -> Vec<GivenNow<'a>> {
    let mut found = Vec::new();
    for (file, moved) in texts.files {
        let text = text_of(&moved.now);
        for import in Parsed::new(&text).imports.iter() {
            let Some((alias, item)) = import.leaf.alias.as_ref().filter(|alias| text.plain(alias) == name).zip(import.leaf.path.last()) else { continue };
            let name = (place_in(&text.text, alias.start), place_in(&text.text, alias.end));
            let is_new = moved.line_before(name.0 .0).is_none();
            if is_new && before(moved, &text, import).is_some_and(|place| places.contains(&(file.clone(), place))) {
                found.push(GivenNow { file: file.clone(), name, item: texts.target_at(file, &text.text, item.start) });
            }
        }
    }
    found
}

/// The rename of a name that a new `use … as` gives, in all new text.
pub(super) fn rename_new(msg: &Value, asked: &Asked, (at, text): (Place, &str), files: &Files, world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
    let known = handler(msg, world.mr, world.ov, world.conv);
    let ws = world.mr.find_workspace_for_path(Path::new(&asked.file)).filter(|_| known.is_ok() || is_nothing(&known));
    let Some(ws) = ws else { return known };
    let texts = Texts { ws, now: world.ov, files };
    let Some((item, word)) = item_now(asked, (at, text), &texts).zip(raw_names::token_at(text, byte_at(text, at))) else { return known };
    let (target, name) = (texts.target_of(item), raw_names::of_token(&text[word.clone()]));
    let uses = Uses { texts, name, target: &target };
    let givers = Givers::of(texts, &target, name, world.conv);
    let asked_text = text_of(text);
    let By::One(asked_giver) = givers.of_name(&asked.file, &Parsed::new(&asked_text), word.start) else { return known };
    // The handler reads the text of the file alone, and also what is no compiled code.
    let mut found = Found::new(msg, known.as_ref().ok().cloned().unwrap_or_else(|| json!({ "changes": {} })));
    let mut told = HashSet::new();
    starts(&found.value, &asked.uri, &mut told);
    for (file, moved) in files.iter().filter(|(file, _)| uses.can_be_in(file)) {
        let mut names = uses.in_new_text(file, moved, world.conv);
        names.retain(|((start, _), _)| !told.contains(&(file.clone(), *start)));
        only_by(&givers, (file, &moved.now), &mut names, |giver| std::ptr::eq(giver, asked_giver));
        found.add((file, &uri_of(file, world.ov), moved), DefKind::Use, name, names)?;
    }
    if found.value["changes"].as_object().is_some_and(|changes| changes.is_empty()) {
        return known;
    }
    Ok(found.value)
}

/// Takes those of `names` for uses of the item that stand for another one and have the name by one of the `givers` that `is_it` takes: in another
/// configuration `use sys::open as connect` gives the name to the item that `sys` has there.
pub(super) fn also_by(givers: &Givers<'_>, (file, text): (&str, &str), names: &mut Told, is_it: impl Fn(&Giver) -> bool) {
    let text = text_of(text);
    let parsed = Parsed::new(&text);
    for ((start, _), same) in names.iter_mut().filter(|(_, same)| !matches!(same, Same::Yes | Same::Declared)) {
        if matches!(givers.of_name(file, &parsed, byte_at(&text.text, *start)), By::One(giver) if is_it(giver)) {
            *same = Same::Yes;
        }
    }
}

/// Leaves those of `names`, places in `text` that stand for the item, that have the name by one of the `givers` that `is_it` takes.
pub(super) fn only_by(givers: &Givers<'_>, (file, text): (&str, &str), names: &mut Told, is_it: impl Fn(&Giver) -> bool) {
    if !names.iter().any(|(_, same)| *same == Same::Yes) {
        return;
    }
    let text = text_of(text);
    let parsed = Parsed::new(&text);
    for ((start, _), same) in names.iter_mut().filter(|(_, same)| *same == Same::Yes) {
        *same = match givers.of_name(file, &parsed, byte_at(&text.text, *start)) {
            By::One(giver) => Same::from(is_it(giver)),
            By::Another => Same::No,
            By::Unknown => Same::Unknown,
        };
    }
}
