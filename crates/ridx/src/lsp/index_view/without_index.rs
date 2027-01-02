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

use super::by_macros::{check_not_written, item_of};
use super::by_text::ByText;
use super::closed::add_changed;
use super::found::{starts, Found};
use super::given::only_by;
use super::givers::{place_in, Givers};
use super::moved_modules::{modules_in, Lines};
use super::older_names::without_given;
use super::places::span;
use super::target::{Item, Target};
use super::text_crates::Beside;
use super::typed::{self, Same, Texts, Told, Uses};
use super::uses::{is_keyword, text_of, uri_of};
use super::uses_left_out::Left;
use super::with_text_crates::There;
use super::{about, byte_at, edited, kept, of_index, uri_to_path, Asked, Handler, IndexView, Place, World};
use crate::lsp::editing::declared_files::declared_files;
use crate::lsp::editing::test_code::is_for_tests;
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::navigation::handle_references;
use crate::lsp::position_converter::Moved;
use ridx_format::{canonicalize_best_effort, raw_names, DefKind, NotIndexed, ResolvedDefinition, WhyNotIndexed, WorkspaceIndex};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

/// How many places, and how many targets, a message names.
const NAMED: usize = 5;

impl IndexView {
    /// The answer of `handler` to a rename, with the uses in code that has no index. All lines lead to the files that it moves.
    pub(super) fn rename(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        if let Some(answer) = super::metavariables::rename(msg, &mut world) {
            return answer;
        }
        // A name that the index has for something else is asked about where its item is declared. One that a `use … as` gives is renamed where it is.
        if let Some(There::Indexed(question)) = self.asked_by_text(msg, &mut world).filter(|there| !there.is_asked(msg)) {
            if name_at(&question, &mut world) == name_at(msg, &mut world) {
                let told = self.messages.len();
                let answer = self.rename(&question, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler)?;
                return check_changed(&answer, &Asked::of(msg), &mut world).map(|()| answer).inspect_err(|_| self.messages.truncate(told));
            }
        }
        let answer = self.rename_in_texts(msg, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler, false)?;
        let mut found = Found::new(msg, answer);
        self.follow_paths(&mut found, &Lines::default(), &mut world)?;
        self.check_manifests(&found.value, &world)?;
        self.check_new_programs(msg, &found.value, &mut world)?;
        super::taken::check(self, msg, &found.value, &mut world)?;
        self.tell_left_in_new_packages(msg, &found.value, &mut world)?;
        Ok(found.value)
    }

    /// Tells where a package that no run has come to yet has the name, when `answer`, that to the rename `msg`, leaves it there. Such a package is not in the
    /// list of what the index lacks.
    fn tell_left_in_new_packages(&mut self, msg: &Value, answer: &Value, world: &mut World<'_>) -> LspResult<()> {
        let asked = Asked::of(msg);
        let Some(ws) = world.mr.find_workspace_for_path(Path::new(&asked.file)) else { return Ok(()) };
        let Some(of) = self.text_crates(ws, world).filter(|of| of.crates.iter().any(|krate| !krate.is_listed && krate.beside == Beside::Nothing)) else { return Ok(()) };
        let is_new = |file: &str| of.beside(file) == Beside::Nothing && of.crates_of(file).iter().any(|&krate| !of.crates[krate].is_listed);
        let (mut question, mut renamed, mut uses) = (msg.clone(), HashSet::new(), HashSet::new());
        question["method"] = "textDocument/references".into();
        question["params"]["context"] = serde_json::json!({ "includeDeclaration": true });
        let there = World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv };
        let found = self.all_uses_and_by_text(&question, there, &|msg, mr, ov, conv| Ok(handle_references(msg, mr.doc_ws(msg), ov, conv)))?;
        starts(&found, &asked.uri, &mut uses);
        uses.extend(self.possible.starts());
        starts(answer, &asked.uri, &mut renamed);
        let (name, mut left) = (self.possible.name(), BTreeSet::new());
        let mut by_file: BTreeMap<String, Vec<Place>> = BTreeMap::new();
        uses.difference(&renamed).filter(|(file, _)| is_new(file)).for_each(|(file, place)| by_file.entry(file.clone()).or_default().push(*place));
        for (file, places) in by_file {
            let Some(text) = of.text(&file) else { continue };
            // What has another name keeps it.
            let has_name = |at: &Place| raw_names::token_at(text, byte_at(text, *at)).is_some_and(|word| raw_names::is_token_of(&text[word], &name));
            let mut named: Told = places.into_iter().filter(has_name).map(|at| ((at, at), Same::Yes)).collect();
            without_given(text, &name, &mut named);
            left.extend(named.into_iter().map(|((start, _), _)| (file.clone(), start.0 + 1)));
        }
        if !left.is_empty() {
            let places = list_places(ws, &Vec::from_iter(left));
            self.messages.push(format!("Some places were not renamed. No run has indexed the code yet, and `{name}` may be the same there: {places}."));
        }
        Ok(())
    }

    /// `is_made`: the item is one that a macro makes, and gets another name by a rename of what it is made of.
    pub(super) fn rename_in_texts(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>, is_made: bool) -> LspResult<Value> {
        let mut left = Left::default();
        let answer = self.all_uses(msg, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler, &mut left)?;
        // The edits of the uses alone would leave the declaration with its old name.
        if self.is_gone && self.declared.is_empty() {
            return Err(LspError::declaration_moved());
        }
        let answer = self.with_alternatives(msg, answer, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler, &mut left)?;
        let mut answer = self.with_visibilities(msg, answer, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv })?;
        for (file, at) in modules_in(&answer, &mut world) {
            let question = about(msg, &uri_of(&file, world.ov), at);
            answer = self.with_visibilities(&question, answer, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv })?;
        }
        let mut answer = self.with_matched(msg, answer, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv })?;
        if !is_made {
            let (asked, files) = (Asked::of(msg), edited(world.mr, world.ov));
            let text = text_of(&asked, &mut world);
            let ws = world.mr.find_workspace_for_path(Path::new(&asked.file));
            let item = ws.and_then(|ws| {
                let item = item_asked(&asked, &Texts { ws, now: world.ov, files: &files }, &text).or_else(|| item_of(ws, &answer, (&files, &mut *world.conv)));
                Some((ws, item?))
            });
            // A name that a `use … as` gives is none that a macro of another crate has.
            let is_own = |item: &ResolvedDefinition<'_>| {
                asked.at.and_then(|at| raw_names::token_at(&text, byte_at(&text, at))).is_none_or(|word| raw_names::is_token_of(&text[word], own_name(item)))
            };
            super::incomplete::check(&asked, &text, item.as_ref().map(|(ws, d)| (*ws, d)), &answer, world.ov, world.conv)?;
            item.filter(|(_, item)| is_own(item)).map_or(Ok(()), |(ws, item)| check_not_written(ws, &item, &answer, (&files, &mut *world.conv)))?;
            answer = self.with_made(msg, answer, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv })?;
        }
        let asked = Asked::of(msg);
        let by_text = world.mr.find_workspace_for_path(Path::new(&asked.file)).and_then(|ws| self.text_crates(ws, &world));
        check_changed(&answer, &asked, &mut world)?;
        let ws = world.mr.find_workspace_for_path(Path::new(&asked.file));
        self.messages.extend(ws.and_then(|ws| left.message(ws, &answer)));
        let answer = self.with_older(msg, answer, &mut world)?;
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
            // The texts can tell that it is something of a crate outside the workspace.
            if let Some(of) = by_text.as_deref().filter(|of| of.text(&file) == Some(&*moved.now)) {
                let at: Vec<usize> = names.iter().map(|((start, _), _)| byte_at(&moved.now, *start)).collect();
                let mut outside = ByText { texts, of }.are_outside(&file, &at).into_iter();
                names.retain(|(_, same)| !outside.next().unwrap_or_default() || *same != Same::Unknown);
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

/// The name that `msg` asks about.
fn name_at(msg: &Value, world: &mut World<'_>) -> Option<String> {
    let asked = Asked::of(msg);
    let text = text_of(&asked, world);
    raw_names::token_at(&text, byte_at(&text, asked.at?)).map(|word| raw_names::of_token(&text[word]).to_string())
}

/// The item of the index that `msg` asks to rename.
fn item_asked<'a>(asked: &Asked, texts: &Texts<'a>, text: &str) -> Option<ResolvedDefinition<'a>> {
    let at = asked.at?;
    let word = raw_names::token_at(text, byte_at(text, at))?;
    item_at(asked, (at, text, word.start), texts, true)?.ok().filter(|item| is_seen_elsewhere(item.kind))
}

/// An error when the edits of a rename leave the name that was asked about as it is.
fn check_changed(answer: &Value, asked: &Asked, world: &mut World<'_>) -> LspResult<()> {
    let Some(name) = unchanged(answer, asked, world) else { return Ok(()) };
    let (line, file) = (asked.at.unwrap_or_default().0 + 1, &asked.file);
    Err(LspError::request_failed(format!("Cannot rename `{name}`: it is not known what the one in line {line} of {file} is")))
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
    // A call can resolve a token of a macro body even when its definition file has no ordinary reference there.
    let known = before
        .filter(|before| texts.ws.is_known_at(&known_in, (before.0 + 1, col), name) || (text.contains("macro") && texts.ws.is_known_in_macro(&asked.file, before.0 + 1, col)));
    let known = known.and_then(|before| texts.ws.find_definition_at(&asked.file, before.0 + 1, col));
    let by_text = || if is_rename { texts.renamed_at(&asked.file, text, byte) } else { texts.named_at(&asked.file, text, byte) };
    if texts.files.get(&asked.file).is_some_and(|moved| moved.by_text.is_some() && moved.is_read_anew(at.0)) {
        return by_text().or(known.map(Ok));
    }
    known.map(Ok).or_else(by_text)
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
        typed::name_of(below.as_deref().unwrap_or(path))
    })
}

/// The first of `all`, and how many more there are.
fn list(all: Vec<String>) -> String {
    let more = all.len().saturating_sub(NAMED);
    let named = all.into_iter().take(NAMED).collect::<Vec<_>>().join(", ");
    named + &if more > 0 { format!(" and {more} more") } else { String::new() }
}

/// The places `all`, each a file and a line, as a message has them.
pub(super) fn list_places(ws: &WorkspaceIndex, all: &[(String, u32)]) -> String {
    let below = |file: &str| {
        ws.workspace_root().and_then(|root| Path::new(file).strip_prefix(root).ok()).map_or_else(|| file.to_string(), |file| file.display().to_string().replace('\\', "/"))
    };
    list(all.iter().map(|(file, line)| format!("{}:{line}", below(file))).collect())
}

/// The targets `missing` as a message has them, and why they have no index.
pub(super) fn list_targets(missing: &[&NotIndexed]) -> String {
    let targets = missing.iter().map(|of| format!("{}`{}` of {}", if of.tests { "the unit tests of " } else { "" }, of.target, of.package)).collect();
    let needs: BTreeSet<String> = missing.iter().filter(|of| of.reason == WhyNotIndexed::Dependency).flat_map(|of| &of.needs).map(|name| format!("`{name}`")).collect();
    let why = if needs.is_empty() { String::new() } else { format!(" They need {}, which was not compiled.", list(needs.into_iter().collect())) };
    format!("Targets without an index: {}.{why}", list(targets))
}

/// What is shown when `name` stayed at the places `left`, in code of the targets `missing`, or in code that is left out when there are none.
pub(super) fn message(name: &str, ws: &WorkspaceIndex, left: &[(String, u32)], missing: &[&NotIndexed]) -> String {
    let places = list_places(ws, left);
    if missing.is_empty() {
        return format!("Some places were not renamed. A `cfg` leaves that code out here, and `{name}` may be the same there: {places}.");
    }
    format!("Some places were not renamed. There is no index of the code, and `{name}` may be the same there: {places}. {}", list_targets(missing))
}
