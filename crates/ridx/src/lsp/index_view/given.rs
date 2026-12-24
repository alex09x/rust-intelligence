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

use super::places::character_of;
use super::typed::{Same, Target, Texts, Uses};
use super::uses::{is_keyword, is_nothing, starts, uri_of, Found};
use super::{about, byte_at, byte_of_place, kept, of_index, Asked, Files, Handler, Place, World};
use crate::live::LiveLocation;
use crate::lsp::editing::alias_names::{not_given, Import, Parsed, Text};
use crate::lsp::editing::alias_scopes::step;
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::position_converter::{Moved, PositionConverter};
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// What a name stands for: a definition of the index, or the place where new text declares it.
pub(super) type Item<'a> = Result<ResolvedDefinition<'a>, LiveLocation>;

fn text_of(text: &str) -> Text {
    Text { file: String::new(), text: text.to_string() }
}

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

/// What the name at `at` of `text`, the text of now, stands for. Behind `as` it is the item in front.
pub(super) fn item_now<'a>(asked: &Asked, (at, text): (Place, &str), texts: &Texts<'a>) -> Option<Item<'a>> {
    let at = item_before(text, at).unwrap_or(at);
    texts.target_at(&asked.file, text, byte_at(text, at))
}

pub(super) fn target_of(item: Item<'_>) -> Target<'_> {
    match item {
        Ok(def) => Target::Indexed(def, HashSet::new()),
        Err(place) => Target::New(place, true),
    }
}

fn place_in(text: &str, byte: usize) -> Place {
    let start = text[..byte].rfind('\n').map_or(0, |end| end + 1);
    (text[..byte].matches('\n').count() as u32, character_of(&text[start..], byte - start))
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
    let edited = asked.at.zip(files.get(&asked.file)).filter(|&(at, moved)| kept(asked, at, moved, world.ov).is_none());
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
        return if is_own { Ok(None) } else { by(&asked.file, before(moved, &text, import)) };
    }

    let texts = Texts { ws, now: world.ov, files };
    let Some(item) = texts.target_at(&asked.file, &text.text, word.start) else { return Ok(None) };
    if is_keyword(name) || raw_names::is_token_of(name, &name_of(&item, files)) {
        return Ok(None);
    }
    let mut conv = of_index(files);
    if let Some(place) = import.and_then(|import| Some(moved.name_before(place_in(&text.text, import.name()?.start))?.0)) {
        if ws.has_another_name_at(&asked.file, place.0 + 1, conv.utf16_col_to_char_col(&asked.file, place.0 + 1, place.1)) {
            return by(&asked.file, Some(place));
        }
    }
    // Another module has the name.
    let givers = givers(texts, target_of(item), name, &mut conv);
    if givers.is_empty() {
        return Err(LspError::request_failed(not_given(name)));
    }
    let of_module = || {
        let of_import = |import: &Import| import.leaf.path.iter().map(|name| name.start).take(import.leaf.path.len() - 1).collect();
        let modules = modules_named(texts, &asked.file, &parsed, &import.map_or_else(|| parsed.path_before(word.start), of_import));
        let mut there = givers.iter().filter(|giver| giver.modules.iter().any(|module| modules.contains(module)));
        there.next().filter(|_| there.next().is_none())
    };
    let Some(giver) = (if givers.len() == 1 { givers.first() } else { of_module() }) else {
        let line = at.0 + 1;
        let why = format!("several `use … as {name}` give this name, and line {line} is not indexed yet");
        return Err(LspError::request_failed(format!("Cannot rename `{name}`: {why}")));
    };
    by(&giver.file, giver.place)
}

/// The paths of the module that the path of the names at `path` leads to in `file`, one for each crate that has the file.
fn modules_named(texts: Texts<'_>, file: &str, parsed: &Parsed<'_>, path: &[usize]) -> Vec<String> {
    let text = &parsed.text.text;
    let word = |start: usize| raw_names::token_at(text, start).map_or("", |word| &text[word]);
    let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return Vec::new() };
    if path.iter().all(|&name| matches!(word(name), "self" | "super" | "crate")) {
        let around = parsed.modules_around(texts.ws, file, first).into_iter();
        return around.filter_map(|around| path.iter().try_fold(around, |from, &name| step(&from, word(name)))).collect();
    }
    match texts.target_at(file, text, last) {
        Some(Ok(module)) => vec![texts.ws.full_path(&module).into_owned()],
        _ => Vec::new(),
    }
}

/// The own name of `item`.
fn name_of(item: &Item<'_>, files: &Files) -> String {
    match item {
        Ok(def) => def.name.rsplit("::").next().unwrap_or(def.name).to_string(),
        Err(place) => {
            let moved = place.file.to_str().and_then(|file| files.get(file));
            let name = moved.and_then(|moved| Some(moved.now[raw_names::token_at(&moved.now, byte_of_place(&moved.now, place))?].to_string()));
            name.map(|name| raw_names::of_token(&name).to_string()).unwrap_or_default()
        }
    }
}

/// Where the indexed text of a file has the name that `import` gives in `text`, its text of now: there, or in a `use` of the same item in
/// the same module, on a line that is gone.
fn before(moved: &Moved, text: &Text, import: &Import) -> Option<Place> {
    let (alias, item) = (import.leaf.alias.as_ref()?, import.leaf.path.last()?);
    let indexed = text_of(&moved.indexed);
    let parsed = Parsed::new(&indexed);
    let same_name = |import: &&Import| import.leaf.alias.as_ref().is_some_and(|of| indexed.plain(of) == text.plain(alias));
    let place = |import: &Import| Some(place_in(&indexed.text, import.leaf.alias.as_ref()?.start));
    let there = moved.name_before(place_in(&text.text, alias.start)).map(|(start, _)| start);
    let modules = Parsed::new(text).modules_in_text(alias.start);
    let of_item = |import: &&Import| {
        let is_item = import.leaf.path.last().is_some_and(|of| indexed.plain(of) == text.plain(item));
        is_item && parsed.modules_in_text(import.leaf.path[0].start) == modules
    };
    let mut all = parsed.imports.iter().filter(same_name);
    let gone = || parsed.imports.iter().filter(same_name).filter(of_item).filter_map(place).find(|place| moved.line_now(place.0).is_none());
    there.filter(|there| all.any(|import| place(import) == Some(*there))).or_else(gone)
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
        for import in &Parsed::new(&text).imports {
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

/// A `use … as` that gives an item the name asked about.
struct Giver {
    file: String,
    /// Where the indexed text has the name, if it does.
    place: Option<Place>,
    /// The paths of the module it is in.
    modules: Vec<String>,
}

/// The ones that give the item `target` the name `name` now.
fn givers(texts: Texts<'_>, target: Target<'_>, name: &str, conv: &mut PositionConverter) -> Vec<Giver> {
    let has_name = |text: &str| raw_names::places(text, name).next().is_some();
    let uses = Uses { texts, name, target: &target };
    let mut found = Vec::new();
    for (file, moved) in texts.files.iter().filter(|(_, moved)| has_name(&moved.now)) {
        let text = text_of(&moved.now);
        let parsed = Parsed::new(&text);
        for import in parsed.imports.iter().filter(|import| import.leaf.alias.as_ref().is_some_and(|alias| text.plain(alias) == name)) {
            let item = import.leaf.path.last().and_then(|item| texts.target_at(file, &text.text, item.start));
            if item.is_some_and(|item| uses.is_target(item, conv) == Same::Yes) {
                let modules = parsed.modules_around(texts.ws, file, import.leaf.path[0].start);
                found.push(Giver { file: file.clone(), place: before(moved, &text, import), modules });
            }
        }
    }
    if let Target::Indexed(item, _) = &target {
        found.extend(indexed_givers(texts.ws, item, name, conv).into_iter().filter(|giver| !texts.files.contains_key(&giver.file)));
    }
    found
}

/// The same for the texts that were indexed.
fn indexed_givers(ws: &WorkspaceIndex, item: &ResolvedDefinition<'_>, name: &str, conv: &mut PositionConverter) -> Vec<Giver> {
    let mut uses: BTreeMap<String, HashSet<(u32, u32)>> = BTreeMap::new();
    for r in ws.references_of_item(item) {
        let path = r.resolved_path();
        if let Some(file) = path.to_str().filter(|_| !ws.is_external_path(&path)) {
            uses.entry(file.to_string()).or_default().insert((r.span.start_line(), r.span.start_col()));
        }
    }
    let mut found = Vec::new();
    for (file, uses) in uses {
        let Some(text) = conv.text_of(&file).filter(|text| raw_names::places(text, name).next().is_some()) else { continue };
        let text = text_of(&text);
        let parsed = Parsed::new(&text);
        let given = |import: &Import| {
            let alias = import.leaf.alias.as_ref().filter(|alias| text.plain(alias) == name)?;
            uses.contains(&text.place_of(import.leaf.path.last()?.start)).then(|| Giver {
                file: file.clone(),
                place: Some(place_in(&text.text, alias.start)),
                modules: parsed.modules_around(ws, &file, alias.start),
            })
        };
        found.extend(parsed.imports.iter().filter_map(given));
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
    let (target, name) = (target_of(item), raw_names::of_token(&text[word]));
    let uses = Uses { texts, name, target: &target };
    // The handler reads the text of the file alone, and also what is no compiled code.
    let mut found = Found::new(msg, known.as_ref().ok().cloned().unwrap_or_else(|| json!({ "changes": {} })));
    let mut told = HashSet::new();
    starts(&found.value, &asked.uri, &mut told);
    for (file, moved) in files.iter().filter(|(file, _)| uses.can_be_in(file)) {
        let mut names = uses.in_new_text(file, moved, world.conv);
        names.retain(|((start, _), same)| *same != Same::Unknown || !told.contains(&(file.clone(), *start)));
        found.add((file, &uri_of(file, world.ov), moved), DefKind::Use, name, names)?;
    }
    if found.value["changes"].as_object().is_some_and(|changes| changes.is_empty()) {
        return known;
    }
    Ok(found.value)
}
