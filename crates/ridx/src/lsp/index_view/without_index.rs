/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A rename in code that has no index although a target of the workspace compiles it: unit tests that need a crate with errors, say
//! (issue #162). The text tells what a name is there. Where it does not, the name stays, and the client shows where.

use super::closed::add_changed;
use super::found::{starts, Found};
use super::given::only_by;
use super::givers::{place_in, Givers};
use super::places::span;
use super::target::{Item, Target};
use super::typed::{Same, Texts, Told, Uses};
use super::uses::{is_keyword, text_of, uri_of};
use super::uses_left_out::Left;
use super::{byte_at, edited, kept, of_index, uri_to_path, Asked, Handler, IndexView, Place, World};
use crate::lsp::editing::declared_files::declared_files;
use crate::lsp::editing::test_code::is_for_tests;
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::position_converter::Moved;
use ridx_format::{canonicalize_best_effort, raw_names, DefKind, NotIndexed, ResolvedDefinition, WhyNotIndexed, WorkspaceIndex};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

/// How many places, and how many targets, a message names.
const NAMED: usize = 5;

impl IndexView {
    /// The answer of `handler` to a rename, with the uses in code that has no index.
    pub(super) fn rename(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        let mut left = Left::default();
        let answer = self.all_uses(msg, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler, &mut left)?;
        let answer = self.with_alternatives(msg, answer, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler, &mut left)?;
        let answer = self.with_visibilities(msg, answer, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv })?;
        let answer = self.with_matched(msg, answer, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv })?;
        let asked = Asked::of(msg);
        if let Some(name) = unchanged(&answer, &asked, &mut world) {
            return Err(LspError::request_failed(format!(
                "Cannot rename `{name}`: it is not known what the one in line {} of {} is",
                asked.at.unwrap_or_default().0 + 1,
                asked.file
            )));
        }
        let ws = world.mr.find_workspace_for_path(Path::new(&asked.file));
        self.messages.extend(ws.and_then(|ws| left.message(ws, &answer)));
        let Some((ws, at)) = ws.filter(|ws| ws.not_indexed().is_some_and(|missing| !missing.is_empty())).zip(asked.at) else { return Ok(answer) };
        let (text, mut files) = (text_of(&asked, &mut world), edited(world.mr, world.ov));
        let Some(word) = raw_names::token_at(&text, byte_at(&text, at)) else { return Ok(answer) };
        let place = (at, &*text, word.start);
        let name = name_to_look_for(&asked, place, &Texts { ws, now: world.ov, files: &files }, &text[word]);
        let Some(name) = name.filter(|name| !is_keyword(name)) else { return Ok(answer) };
        add_changed(&mut files, &self.sources.changed(ws, world.conv), &name, &mut world);
        let texts = Texts { ws, now: world.ov, files: &files };
        let Some(item) = item_at(&asked, place, &texts, true).and_then(Result::ok).filter(|item| is_seen_elsewhere(item.kind)) else { return Ok(answer) };
        let open_or_saved = |file: &Path| world.ov.get(&file.to_string_lossy()).map(|open| open.text.clone()).or_else(|| std::fs::read_to_string(file).ok());
        let krate = item.reader_idx.map(|reader| ws.readers()[reader].crate_name());
        let without = ws.without_index(&Vec::from_iter(krate), |root| declared_files(root, open_or_saved));
        if without.is_empty() {
            return Ok(answer);
        }

        let (kind, is_given) = (item.kind, !raw_names::is_token_of(&name, own_name(&item)));
        let items = ws.items_of_rename(&item);
        let target = Target::Indexed(item, HashSet::new(), Some(items));
        let uses = Uses { texts, name: &name, target: &target };
        let mut conv = of_index(&files);
        let givers = is_given.then(|| Givers::of(texts, &target, &name, &mut conv));
        let mut found = Found::new(msg, answer);
        let mut edits = HashSet::new();
        starts(&found.value, &asked.uri, &mut edits);
        let renamed = edits.clone();
        let (mut left, mut missing): (Vec<(String, u32)>, Vec<&NotIndexed>) = (Vec::new(), Vec::new());
        let (sources, are_all) = without.files();
        for path in sources {
            let file = name_of(ws, &world, &path);
            let known_in = ws.resolved_reader_file_ids(&file);
            let of = without.targets_of(&path, !known_in.is_empty());
            let Some(now) = open_or_saved(Path::new(&file)).filter(|now| !of.is_empty() && raw_names::places(now, &name).next().is_some()) else { continue };
            let moved = files.get(&file).cloned().unwrap_or_else(|| Arc::new(Moved::new(now.clone(), now)));
            let (tree, indexed) = (ridx_syntax::parse(&moved.now), ridx_syntax::parse(&moved.indexed));
            // What is new in a file that has an index was looked at with the rest. A line of the tests can stand in other code now.
            let is_unread = |line: u32, col: u32| {
                let Some(before) = moved.line_before(line) else { return known_in.is_empty() };
                let is_of_tests = || is_for_tests(&tree, byte_of(&moved.now, line, col)) || is_for_tests(&indexed, byte_of(&moved.indexed, before, col));
                known_in.is_empty() || (!ws.is_known_at(&known_in, (before + 1, col), &name) && is_of_tests())
            };
            let mut names: Told = uses.told(&file, &moved, is_unread, &mut conv);
            names.retain(|((start, _), _)| !edits.contains(&(file.clone(), *start)));
            if let Some(givers) = &givers {
                only_by(givers, (&file, &moved.now), &mut names, |giver| renamed.contains(&(giver.file.clone(), giver.now)));
            }
            let (known, unknown): (Told, Told) = names.into_iter().filter(|(_, same)| matches!(same, Same::Yes | Same::Unknown)).partition(|(_, same)| *same == Same::Yes);
            found.add((&file, &uri_of(&file, world.ov), &moved), kind, &name, known)?;
            if !unknown.is_empty() {
                left.extend(unknown.iter().map(|((start, _), _)| (file.clone(), start.0 + 1)));
                missing.extend(of.into_iter().filter(|of| !missing.contains(of)).collect::<Vec<_>>());
            }
        }
        if !left.is_empty() {
            self.messages.push(message(&name, ws, &left, &missing));
        }
        if !are_all {
            self.messages.push(format!("Not every file was looked at for `{name}`: there are too many beside the code that has no index."));
        }
        Ok(found.value)
    }
}

/// The name that was asked about, when the edits of a rename leave it as it is: these are other places of the item than the one that is wanted.
fn unchanged(answer: &Value, asked: &Asked, world: &mut World<'_>) -> Option<String> {
    let in_changes = answer["changes"].as_object().into_iter().flatten().map(|(uri, edits)| (uri.as_str(), edits));
    let in_documents = answer["documentChanges"].as_array().into_iter().flatten().filter_map(|document| Some((document["textDocument"]["uri"].as_str()?, &document["edits"])));
    let all: Vec<(&str, &Value)> = in_changes.chain(in_documents).collect();
    let (text, at) = (text_of(asked, world), asked.at.filter(|_| !all.is_empty())?);
    let word = raw_names::token_at(&text, byte_at(&text, at))?;
    let (start, end) = (place_in(&text, word.start), place_in(&text, word.end));
    let edits = all.into_iter().filter(|(uri, _)| uri_to_path(uri) == asked.file).filter_map(|(_, edits)| edits.as_array()).flatten();
    let is_changed = edits.filter_map(|edit| span(&edit["range"])).any(|(from, to)| from <= end && start <= to);
    // The type is renamed at `Self`, which stays.
    let name = raw_names::of_token(&text[word]);
    (!is_changed && !is_keyword(name)).then(|| name.to_string())
}

/// The byte at a line, from 0, and a column in characters, from 1.
fn byte_of(text: &str, line: u32, col: u32) -> usize {
    let start = super::line_start(text, line);
    start + super::places::byte_of_col(text[start..].lines().next().unwrap_or_default(), col)
}

/// The name to look for when `word` is asked about: at `Self` that of the type.
pub(super) fn name_to_look_for(asked: &Asked, place: (Place, &str, usize), texts: &Texts<'_>, word: &str) -> Option<String> {
    match raw_names::of_token(word) {
        "Self" => item_at(asked, place, texts, false).and_then(Result::ok).map(|item| own_name(&item).to_string()),
        name => Some(name.to_string()),
    }
}

/// What is asked about: the definition that the index has at the place, or what the name there stands for by the text. For a rename that is the item
/// of the trait at an implementation.
pub(super) fn item_at<'a>(asked: &Asked, (at, text, byte): (Place, &str, usize), texts: &Texts<'a>, is_rename: bool) -> Option<Item<'a>> {
    let before = match texts.files.get(&asked.file) {
        Some(moved) => kept(asked, at, moved, texts.now),
        None => Some(at),
    };
    let word = raw_names::token_at(text, byte)?;
    let (name, known_in) = (raw_names::of_token(&text[word.clone()]), texts.ws.resolved_reader_file_ids(&asked.file));
    let col = text[text[..word.start].rfind('\n').map_or(0, |end| end + 1)..word.start].chars().count() as u32 + 1;
    // Where the index knows no name it goes by the spelling.
    let known = before.filter(|before| texts.ws.is_known_at(&known_in, (before.0 + 1, col), name));
    let known = known.and_then(|before| texts.ws.find_definition_at(&asked.file, before.0 + 1, col));
    known.map(Ok).or_else(|| if is_rename { texts.renamed_at(&asked.file, text, byte) } else { texts.named_at(&asked.file, text, byte) })
}

pub(super) fn own_name<'a>(item: &ResolvedDefinition<'a>) -> &'a str {
    item.name.rsplit("::").next().unwrap_or(item.name)
}

pub(super) fn is_seen_elsewhere(kind: DefKind) -> bool {
    !matches!(kind, DefKind::Local | DefKind::TyParam | DefKind::ConstParam | DefKind::LifetimeParam)
}

/// The name of the file `path`, a path without links, as the client or the index has it.
pub(super) fn name_of(ws: &WorkspaceIndex, world: &World<'_>, path: &Path) -> String {
    let open = world.ov.open_file_paths().into_iter().find(|open| canonicalize_best_effort(Path::new(open)) == path);
    open.unwrap_or_else(|| {
        let root = ws.workspace_root();
        let below = root.and_then(|root| Some(root.join(path.strip_prefix(canonicalize_best_effort(root)).ok()?)));
        below.as_deref().unwrap_or(path).to_string_lossy().into_owned()
    })
}

/// What is shown when `name` stayed at the places `left`, in code of the targets `missing`, or in code that is left out when there are none.
pub(super) fn message(name: &str, ws: &WorkspaceIndex, left: &[(String, u32)], missing: &[&NotIndexed]) -> String {
    let list = |all: Vec<String>| {
        let more = all.len().saturating_sub(NAMED);
        let named = all.into_iter().take(NAMED).collect::<Vec<_>>().join(", ");
        named + &if more > 0 { format!(" and {more} more") } else { String::new() }
    };
    let below = |file: &str| {
        ws.workspace_root().and_then(|root| Path::new(file).strip_prefix(root).ok()).map_or_else(|| file.to_string(), |file| file.display().to_string().replace('\\', "/"))
    };
    let places = list(left.iter().map(|(file, line)| format!("{}:{line}", below(file))).collect());
    if missing.is_empty() {
        return format!("Some places were not renamed. A `cfg` leaves that code out here, and `{name}` may be the same there: {places}.");
    }
    let targets = missing.iter().map(|of| format!("{}`{}` of {}", if of.tests { "the unit tests of " } else { "" }, of.target, of.package)).collect();
    let needs: BTreeSet<String> = missing.iter().filter(|of| of.reason == WhyNotIndexed::Dependency).flat_map(|of| &of.needs).map(|name| format!("`{name}`")).collect();
    let why = if needs.is_empty() { String::new() } else { format!(" They need {}, which was not compiled.", list(needs.into_iter().collect())) };
    format!("Some places were not renamed. There is no index of the code, and `{name}` may be the same there: {places}. Targets without an index: {}.{why}", list(targets))
}
