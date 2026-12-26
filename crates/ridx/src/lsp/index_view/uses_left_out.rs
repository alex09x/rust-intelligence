/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The uses of a name in code that a `#[cfg(…)]` leaves out, for another platform or without a feature. The index has nothing of them, and a
//! rename that passes over them breaks that code. The rest of the answer comes from [`IndexView::uses`].

use super::alternatives::In;
use super::conditions::{conditions_around, Condition};
use super::found::{starts, without, Found};
use super::given::only_by;
use super::givers::{place_in, Givers};
use super::left_out::{flags_of, Configuration};
use super::names_left_out::NamesLeftOut;
use super::places::Span;
use super::setting::{settings, Setting};
use super::target::{New, Target};
use super::typed::{is_item, name_of, Same, Texts, Told, Uses};
use super::uses::{external_symbol, is_external, is_keyword, text_of, uri_of};
use super::without_index::{is_seen_elsewhere, item_at, message, name_to_look_for, own_name};
use super::{byte_at, byte_of_place, edited, of_index, Asked, Handler, IndexView, World};
use crate::lsp::closed_files::is_of_library;
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::position_converter::{Moved, PositionConverter};
use ridx_format::{raw_names, WorkspaceIndex};
use ridx_syntax::{use_leaves, SyntaxKind};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

/// A file with its text, and places of the name in it.
type InFile = (String, Arc<Moved>, HashSet<Span>);

/// The places that a rename leaves as they are, as it is not known what the name is there.
#[derive(Default)]
pub(super) struct Left {
    name: String,
    places: BTreeSet<In>,
    /// Those that it does change, for an item that is left out, in code that is not: here they name something else.
    pub shared: BTreeSet<In>,
    /// What other configurations have in place of the item.
    pub others: BTreeSet<In>,
}

impl Left {
    pub fn add(&mut self, others: Self) {
        self.places.extend(others.places);
        self.shared.extend(others.shared);
        self.others.extend(others.others);
    }

    /// What is shown of those that `answer`, the edits of the rename, has not changed.
    pub fn message(self, ws: &WorkspaceIndex, answer: &Value) -> Option<String> {
        let mut changed = HashSet::new();
        starts(answer, "", &mut changed);
        let lines: BTreeSet<(String, u32)> = self.places.into_iter().filter(|place| !changed.contains(place)).map(|(file, at)| (file, at.0 + 1)).collect();
        (!lines.is_empty()).then(|| message(&self.name, ws, &Vec::from_iter(lines), &[]))
    }
}

impl IndexView {
    /// The answer of `handler` to a question about the uses of a name, with those in code that is left out. `left`: gets the places that a rename
    /// does not change, as it is not known what is there.
    pub(super) fn all_uses(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>, left: &mut Left) -> LspResult<Value> {
        let known = self.uses(msg, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler);
        let (asked, files) = (Asked::of(msg), edited(world.mr, world.ov));
        let Some((ws, at)) = world.mr.find_workspace_for_path(Path::new(&asked.file)).zip(asked.at) else { return known };
        let text = text_of(&asked, &mut world);
        // A rename is refused there, and highlights are in the file.
        let is_asked = msg["method"] == "textDocument/references" || !is_of_library(ws, &asked.file);
        let Some(word) = raw_names::token_at(&text, byte_at(&text, at)).filter(|_| is_asked) else { return known };
        let texts = Texts { ws, now: world.ov, files: &files };
        let place = (at, &*text, word.start);
        let Some(name) = name_to_look_for(&asked, place, &texts, &text[word.clone()]).filter(|name| !is_keyword(name)) else { return known };
        let is_rename = msg["method"] == "textDocument/rename";
        let mut with_name = self.left_out.files(ws, &mut self.sources, &name);
        if msg["method"] == "textDocument/documentHighlight" {
            // One is asked for wherever the cursor rests.
            let is_there = || texts.is_unknown_and_left_out(&asked, (at, &text, word.start)) || files.get(&asked.file).is_some_and(|moved| moved.is_unindexed);
            with_name.retain(|file| *file == asked.file && is_there());
        }
        if with_name.is_empty() {
            return known;
        }
        let known = match known {
            // What only such code declares is new to the index.
            Err(error) if is_rename && error.message.starts_with("No renameable symbol") && texts.is_off(&asked.file, &text, word.start) => (json!({ "changes": {} }), Some(error)),
            known => (known?, None),
        };
        let (known, error) = known;
        let Some(item) = item_at(&asked, place, &texts, is_rename).filter(|item| item.as_ref().map_or(true, |item| is_seen_elsewhere(item.kind))) else {
            let mut changed = HashSet::new();
            starts(&known, &asked.uri, &mut changed);
            if is_rename && is_guess(&changed, &asked, &text, word.start) && texts.is_off(&asked.file, &text, word.start) {
                return Err(LspError::request_failed(format!("Cannot rename `{name}`: a `cfg` leaves the code out here, and it is not known what the name stands for")));
            }
            return error.map_or(Ok(known), Err);
        };
        if is_rename && is_external(ws, &item) {
            return Err(external_symbol(&name));
        }
        let is_given = item.as_ref().is_ok_and(|def| !raw_names::is_token_of(&name, own_name(def)));
        let target = match item {
            Ok(def) => {
                let items = if is_rename { ws.items_of_rename(&def) } else { ws.items_of_references(&def) };
                Target::Indexed(def, HashSet::new(), Some(items))
            }
            new => texts.target_of(new),
        };
        let kind = match &target {
            Target::Indexed(def, ..) => def.kind,
            Target::New(new) => new.kind,
        };
        let known = match &target {
            // What the handler has of such an item goes by the text of its file.
            Target::New(new) if texts.is_of_left_out(&new.place) => without(known, &asked.uri, &with_name),
            _ => known,
        };
        let uses = Uses { texts, name: &name, target: &target };
        let mut conv = of_index(&files);
        let givers = is_given.then(|| Givers::of(texts, &target, &name, &mut conv));
        let mut found = Found::new(msg, known);
        let (mut told, mut told_left_out) = (HashSet::new(), HashSet::new());
        starts(&found.value, &asked.uri, &mut told);
        // The names in each package, by the conditions that they are behind.
        let text_now = |file: &str| texts.now.get(file).map(|open| open.text.clone()).or_else(|| std::fs::read_to_string(file).ok());
        let mut left_out: BTreeMap<&Path, BTreeMap<BTreeSet<Condition>, Vec<InFile>>> = BTreeMap::new();
        for file in with_name.into_iter().filter(|file| uses.can_be_in(file)) {
            let is_indexed = ws.source_hash_for_file(&file).is_some();
            let Some(moved) = files.get(&file).cloned().or_else(|| Some(Arc::new(as_it_is(is_indexed, text_now(&file)?)))) else { continue };
            let Some(package) = package_of(ws, &file) else { continue };
            for (span, mut conditions) in uses.left_out(&file, &moved, self.left_out.macros()) {
                conditions.extend(self.left_out.around(&file));
                let places = left_out.entry(package).or_default().entry(conditions).or_default();
                match places.last_mut().filter(|(last, ..)| *last == file) {
                    Some((.., spans)) => _ = spans.insert(span),
                    None => places.push((file.clone(), Arc::clone(&moved), HashSet::from([span]))),
                }
            }
        }
        for (package, names) in left_out {
            let is_set = flags_of(ws, &names.values().flatten().next().map(|(file, ..)| file.clone()).unwrap_or_default());
            for (setting, sets) in settings(names.keys().cloned(), &is_set) {
                let changed = self.left_out.changed(&setting, &is_set).filter(|file| package_of(ws, file) == Some(package));
                let changed = changed.filter_map(|file| Some((file.clone(), setting.text(&text_now(file)?, &is_set)?))).collect();
                let places = || sets.iter().flat_map(|set| &names[set]);
                let there = Configuration::new(&texts, changed, places().map(|(file, ..)| &**file));
                let mut has_other = false;
                for (file, moved, spans) in places() {
                    let mut names = uses.told_there(&there, (file, moved), spans, &mut conv);
                    names.retain(|((start, _), _)| !told.contains(&(file.clone(), *start)));
                    if let Some(givers) = &givers {
                        only_by(givers, (file, &moved.now), &mut names, |giver| told.contains(&(giver.file.clone(), giver.now)));
                    }
                    has_other |= names.iter().any(|(_, same)| *same == Same::No);
                    let (known, unknown): (Told, Told) = names.into_iter().filter(|(_, same)| *same != Same::No).partition(|(_, same)| *same != Same::Unknown);
                    told_left_out.extend(known.iter().map(|((start, _), _)| (file.clone(), *start)));
                    told.extend(known.iter().map(|((start, _), _)| (file.clone(), *start)));
                    found.add((file, &uri_of(file, texts.now), moved), kind, &name, known)?;
                    left.places.extend(unknown.iter().map(|((start, _), _)| (file.clone(), *start)));
                }
                if is_rename && has_other {
                    left.others.extend(uses.others_there((&there, &setting), (&self.left_out, &is_set), &told, &mut conv));
                }
            }
        }
        if let Target::New(new) = &target {
            let sources = self.sources.of(ws);
            let sources = sources.iter().map(|(file, _)| file).filter(|file| found.is_about(file, &asked));
            for (file, moved, names) in in_compiled_code(&uses, new, &self.left_out, sources.collect(), &mut conv) {
                // This configuration has nothing in place of what it leaves out.
                left.shared.extend(names.iter().map(|((start, _), _)| (file.clone(), *start)).filter(|place| is_rename && !told_left_out.contains(place)));
                found.add((&file, &uri_of(&file, texts.now), &moved), kind, &name, names)?;
            }
        }
        if is_rename && found.value["changes"].as_object().is_some_and(|changes| changes.is_empty()) {
            return error.map_or(Ok(found.value), Err);
        }
        left.name = name;
        Ok(found.value)
    }
}

/// Whether `changed`, the places that a rename at the byte `at` of `text` changes, were found by the spelling of the name in the whole workspace. Those
/// of a variable are all in one function, and a name that a `use … as` gives is known in its file.
fn is_guess(changed: &HashSet<In>, asked: &Asked, text: &str, at: usize) -> bool {
    let tree = ridx_syntax::parse(text);
    let node = tree.covering(at);
    let around = std::iter::once(node).chain(tree.ancestors(node)).find(|&node| tree.kind(node).is_item()).map_or(0..text.len(), |item| tree.range(item));
    let is_outside = |(file, at): &In| *file != asked.file || !around.contains(&byte_at(text, *at));
    let uses = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == SyntaxKind::Use);
    let mut given = uses.flat_map(|node| use_leaves(&tree, node)).filter_map(|leaf| leaf.alias);
    changed.iter().any(is_outside) && !given.any(|alias| changed.contains(&(asked.file.clone(), place_in(text, alias.start))))
}

/// The uses of `new`, the target of `uses`, in the compiled code of its package when it is left out itself: where it is there, the names stand for it,
/// and here for what this configuration has in its place. `files`: the ones that are looked at.
fn in_compiled_code(uses: &Uses<'_>, new: &New<'_>, left_out: &NamesLeftOut, files: Vec<&String>, conv: &mut PositionConverter) -> Vec<(String, Arc<Moved>, Told)> {
    let (texts, ws, declared_in) = (&uses.texts, uses.texts.ws, name_of(&new.place.file));
    let Some((text, package)) = texts.text_now(&declared_in).zip(package_of(ws, &declared_in)) else { return Vec::new() };
    let mut conditions = conditions_around(&ridx_syntax::parse(&text), byte_of_place(&text, &new.place), left_out.macros());
    conditions.extend(left_out.around(&declared_in));
    let is_set = flags_of(ws, &declared_in);
    if !is_item(new.kind) || conditions.iter().all(|one| Setting::default().holds(one, &is_set)) {
        return Vec::new();
    }
    let Some((setting, _)) = settings(std::iter::once(conditions), &is_set).pop() else { return Vec::new() };
    let of_package = |file: &&String| package_of(ws, file) == Some(package);
    let files = files.into_iter().filter(of_package).filter_map(|file| {
        let moved = texts.files.get(file).cloned().or_else(|| Some(Arc::new(as_it_is(true, texts.text_now(file)?.into_owned()))))?;
        let spans: HashSet<Span> = uses.names(&moved, |_, _| true)?.0.into_iter().map(|(span, _)| span).collect();
        Some((file, moved, spans))
    });
    let files: Vec<_> = files.collect();
    if files.is_empty() {
        return Vec::new();
    }
    let changed = left_out.changed(&setting, &is_set).filter(of_package).filter_map(|file| Some((file.clone(), setting.text(&texts.text_now(file)?, &is_set)?))).collect();
    let there = Configuration::new(texts, changed, files.iter().map(|(file, ..)| file.as_str()));
    let mut found = Vec::new();
    for (file, moved, spans) in files {
        let mut names = uses.told_there(&there, (file, &moved), &spans, conv);
        names.retain(|(_, same)| *same == Same::Yes);
        if !names.is_empty() {
            found.push((file.clone(), moved, names));
        }
    }
    found
}

/// The folder of the package that `file` is in.
fn package_of<'w>(ws: &'w WorkspaceIndex, file: &str) -> Option<&'w Path> {
    ws.source_root_at(*ws.reader_indices_for_file(file).first()?)
}

/// A file with the text `text`, that the index has or has nothing of.
fn as_it_is(is_indexed: bool, text: String) -> Moved {
    if is_indexed {
        Moved::new(text.clone(), text)
    } else {
        Moved::unindexed(text)
    }
}
