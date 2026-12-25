/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The answer about the uses of a name, taken from the indexed texts to those of now.

use super::given::{given_now, item_before, only_by, target_of, Item};
use super::givers::{other_names, Givers};
use super::macro_bodies::NamesInMacros;
use super::places::{nowhere, position, range, Place, Walk};
use super::typed::{can_be_hidden, Same, Target, Texts, Uses};
use super::uses::{is_keyword, starts, uri_of, Found};
use super::{byte_at, Answer, Asked, World};
use crate::lsp::editing::alias_again::range_of;
use crate::lsp::error::LspResult;
use crate::lsp::navigation::live_db_for;
use crate::lsp::position_converter::{Moved, PositionConverter};
use crate::lsp::protocol::uri_to_path;
use ridx_format::{raw_names, DefKind, WorkspaceIndex};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};

/// The answer for the indexed texts, with its places in the text of now and the uses in new text.
pub(super) fn now(
    msg: &Value,
    (asked, at, text): (&Asked, Place, &str),
    question: &Value,
    ws: &WorkspaceIndex,
    answer: Answer,
    world: &World<'_>,
    in_macros: &mut NamesInMacros,
) -> LspResult<Value> {
    let Answer { value, files, mut conv } = answer;
    let value = value?;
    let moved = |uri: &str| files.get(&uri_to_path(uri)).map(|moved| &**moved);
    // The highlights are in the document asked about.
    let mut found = Found::new(msg, Walk { uri: &asked.uri, moved: &moved, is_strict: true, declared: &nowhere }.walk(&value).unwrap_or(Value::Null));
    let of = Asked::of(question);
    let (place, indexed) = (of.at.unwrap_or_default(), conv.text_of(&of.file).unwrap_or_default());
    let place = item_before(&indexed, place).unwrap_or(place);
    let mut places = HashSet::new();
    starts(&value, &asked.uri, &mut places);
    let written = raw_names::token_at(text, byte_at(text, at)).map(|word| raw_names::of_token(&text[word]).to_string());
    let texts = Texts { ws, now: world.ov, files: &files };
    // The `use`s that give the name have it on lines that were changed, too, whatever they lead to now.
    let (mut items, mut told) = (Vec::new(), HashSet::new());
    if let Some(name) = written.as_ref().filter(|_| found.is_rename()) {
        for given in given_now(&texts, name, &places) {
            found.add((&given.file, &uri_of(&given.file, world.ov), &files[&given.file]), DefKind::Use, name, vec![(given.name, Same::Yes)])?;
            told.insert((given.file, given.name.0));
            items.extend(given.item);
        }
    }
    let mut def_at = |file: &str, place: Place| ws.find_definition_at(file, place.0 + 1, conv.utf16_col_to_char_col(file, place.0 + 1, place.1));
    // Asked in code that no crate compiles, the other places of the name tell what it is.
    let def = def_at(&of.file, place).or_else(|| places.iter().filter(|_| found.is_rename()).find_map(|(file, place)| def_at(file, *place)));
    let Some(def) = def else { return Ok(found.value) };
    let kind = def.kind;
    let name = def.name.rsplit("::").next().unwrap_or(def.name).to_string();
    // The name asked about can be one that a `use … as` gives. A rename is about that one alone.
    let given = written.filter(|written| *written != name && !is_keyword(written) && can_be_hidden(kind));
    let is_about_given = found.is_rename() && given.is_some();
    let mut names: Vec<String> = if is_about_given { given.into_iter().collect() } else { std::iter::once(name).chain(given).collect() };
    // It can be given to another item since.
    let is_other = |item: &Item<'_>| item.as_ref().map_or(true, |item| ws.full_path(item) != ws.full_path(&def));
    let other = items.into_iter().find(|item| is_about_given && is_other(item));
    let items = if found.is_rename() { ws.items_of_rename(&def) } else { ws.items_of_references(&def) };
    let known = Target::Indexed(def, places, Some(items));
    let (target, former) = match other {
        Some(item) => (target_of(item), Some(known)),
        None => (known, None),
    };
    if !found.is_rename() && can_be_hidden(kind) {
        let others = other_names(texts, &target, |file| found.is_about(file, asked), &mut conv);
        names.extend(others.into_iter().filter(|other| !names.contains(other)).collect::<Vec<_>>());
    }
    let (mut givers, mut renamed) = (None, HashSet::new());
    starts(&found.value, &asked.uri, &mut renamed);
    for name in &names {
        let uses = Uses { texts, name, target: &target };
        for (file, moved) in files.iter().filter(|(file, _)| found.is_about(file, asked) && uses.can_be_in(file)).collect::<Vec<_>>() {
            let uri = uri_of(file, world.ov);
            let is_imported_anew = world.ov.get(file).is_some_and(|open| open.imports_changed_for(name));
            let mut names = uses.in_new_text(file, moved, &mut conv);
            if let Some(former) = &former {
                // New text of another crate still has the name for the item before.
                let before = Uses { texts, name, target: former }.in_new_text(file, moved, &mut conv);
                names.iter_mut().zip(before).filter(|(name, (_, before))| name.1 == Same::No && *before == Same::Yes).for_each(|(name, _)| name.1 = Same::Unknown);
            }
            // A name behind `as` is a place to rename, and no use.
            names.retain(|((start, _), _)| !told.contains(&(file.clone(), *start)) && (found.is_rename() || item_before(&moved.now, *start).is_none()));
            if is_about_given && names.iter().any(|(_, same)| *same == Same::Yes) {
                // Another module can give the item the same name.
                let givers = givers.get_or_insert_with(|| Givers::of(texts, &target, name, &mut conv));
                only_by(givers, (file, &moved.now), &mut names, |giver| renamed.contains(&(giver.file.clone(), giver.now)));
            }
            let is_hidden = is_imported_anew || names.iter().any(|(_, same)| *same == Same::No);
            found.add((file, &uri, moved), kind, name, names)?;
            if is_hidden && can_be_hidden(kind) {
                drop_others(&mut found.value, &uri, &uses, (file, moved, is_imported_anew), &mut conv);
            }
        }
        // No code tells what the names are in the parts of macros that no call takes.
        for file in in_macros.files(ws, name, &mut conv).iter().chain(files.keys()).collect::<BTreeSet<_>>() {
            if !found.is_about(file, asked) || !uses.can_be_in(file) {
                continue;
            }
            let open = || world.ov.get(file).map(|open| open.text.clone());
            let text = if files.contains_key(file) { None } else { open().or_else(|| conv.text_of(file)) };
            let same = text.map(|text| Moved::new(text.clone(), text));
            let Some(moved) = files.get(file).map(|moved| &**moved).or(same.as_ref()) else { continue };
            let names = uses.in_unused_macros(file, moved, &mut conv);
            found.add((file, &uri_of(file, world.ov), moved), kind, name, names)?;
        }
    }
    Ok(found.value)
}

/// The edits that a rename makes of a use: with the name of the field in front where the braces of a struct had only one name for both.
pub(super) fn edits_of(kind: DefKind, moved: &Moved, (start, end): (Place, Place), new_name: &str) -> Vec<(Value, String)> {
    if !matches!(kind, DefKind::Field | DefKind::Local) {
        return vec![(range(start, end), new_name.to_string())];
    }
    let name = byte_at(&moved.now, start)..byte_at(&moved.now, end);
    let edits = moved.shorthands().edits(name.clone(), &moved.now[name], kind, new_name);
    edits.into_iter().map(|(bytes, new_text)| (range_of(&moved.now, &bytes), new_text)).collect()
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
            Some(Err(place)) => texts.is_new(&place) && uses.is_target(Err(place), conv) == Same::No,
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
