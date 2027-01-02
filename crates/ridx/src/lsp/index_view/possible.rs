/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Places that an answer leaves out as no text tells what the name is there: in crates that are known by their texts alone ([`TextCrates`]), and in
//! files of such a crate that no text names. Without a word an answer that is short of them looks like a complete one.

use super::places::{range, Place, Span};
use super::target::Target;
use super::text_crates::{Beside, TextCrates, Used};
use super::typed::{name_of, Same, Texts, Told};
use super::uses::uri_of;
use super::without_index::{list_places, list_targets, name_of as name_of_path};
use super::{byte_at, IndexView, World};
use crate::lsp::position_converter::Moved;
use ridx_format::{raw_names, NotIndexed, WithoutIndex, WorkspaceIndex};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// How many places a client can ask for.
const MOST: usize = 100;

/// What an answer is called, for the questions whose answers can be short of places. A client asks the others by itself, and often.
fn answer_to(msg: &Value) -> Option<&'static str> {
    match msg["method"].as_str()? {
        "textDocument/references" => Some("The references"),
        "textDocument/implementation" => Some("The implementations"),
        "callHierarchy/incomingCalls" => Some("The incoming calls"),
        _ => None,
    }
}

/// The places that the answer to a question leaves out.
#[derive(Default)]
pub(super) struct Possible {
    name: String,
    places: BTreeSet<(String, Span)>,
    targets: Vec<NotIndexed>,
    /// Whether one is in a crate that the index has by an older text.
    is_older: bool,
    /// Whether there were too many files to look at.
    is_cut: bool,
    /// What a client gets that asks for those of the last answer.
    last: Value,
}

/// Where code can have an item, as far as the index does not tell.
pub(super) struct Gaps<'a> {
    of: &'a Arc<TextCrates>,
    without: WithoutIndex<'a>,
    /// The numbers of the crates with a text that can have the item.
    crates: BTreeSet<usize>,
}

impl<'a> Gaps<'a> {
    /// Those for `target`.
    pub fn new(texts: &Texts<'a>, of: &'a Arc<TextCrates>, target: &Target<'_>) -> Self {
        let ws = texts.ws;
        let (units, file) = match target {
            Target::Indexed(def, _, items) => (items.as_ref().map_or_else(|| def.reader_idx.into_iter().collect(), |items| items.crates().to_vec()), None),
            Target::New(new) => (new.crates_in(ws).to_vec(), Some(name_of(&new.place.file))),
        };
        let own = file.map(|file| of.crates_of(&file)).unwrap_or_default();
        let is_it = |used: &Used| match used {
            Used::ByText(number) => own.contains(number) || ws.readers_of_file(&of.crates[*number].modules[0].file).iter().any(|unit| units.contains(unit)),
            Used::Indexed(root) => {
                let there = ws.readers_of_file(root);
                units.iter().any(|&unit| ws.is_reader_in_dep_graph(&there, unit))
            }
        };
        let names: BTreeSet<String> =
            units.iter().map(|&unit| ws.readers()[unit].crate_name().to_string()).chain(own.iter().map(|&number| of.crates[number].name.clone())).collect();
        let files_of = |root: &Path| of.crates.iter().find(|krate| krate.root == root).map(|krate| krate.files.clone()).unwrap_or_default();
        Self {
            of,
            without: ws.without_index(&names.iter().map(String::as_str).collect::<Vec<_>>(), files_of),
            crates: (0..of.crates.len()).filter(|&krate| of.can_use(krate, is_it)).collect(),
        }
    }

    /// Whether `file` can have the item, and the targets without an index that compile it.
    fn targets_of(&self, file: &str) -> Option<Vec<&'a NotIndexed>> {
        let own = self.of.crates_of(file);
        let targets = self.without.targets_of(Path::new(file), self.of.beside(file) == Beside::Crate);
        let can_have = if own.is_empty() { !targets.is_empty() } else { !own.is_disjoint(&self.crates) };
        can_have.then_some(targets)
    }

    /// The files that no text names, with one of `names`: a macro can declare them. And whether these are all.
    pub fn unnamed_files(&self, ws: &WorkspaceIndex, world: &World<'_>, names: &BTreeSet<String>) -> (Vec<(String, Moved)>, bool) {
        if self.without.is_empty() {
            return (Vec::new(), true);
        }
        let named: BTreeSet<&Path> = self.of.crates.iter().flat_map(|krate| &krate.files).map(|file| file.as_path()).collect();
        let (files, are_all) = self.without.files();
        let read = |path: &PathBuf| {
            let file = name_of_path(ws, world, path);
            let text = world.ov.get(&file).map(|open| open.text.clone()).or_else(|| std::fs::read_to_string(path).ok())?;
            let is_it = names.iter().any(|name| raw_names::places(&text, name).next().is_some()) && ws.readers_of_file(&file).is_empty();
            is_it.then(|| (file, Moved::unindexed(text)))
        };
        (files.iter().filter(|path| !named.contains(path.as_path())).filter_map(read).collect(), are_all)
    }
}

impl Possible {
    /// Starts anew, for an item with the name `name`.
    pub fn begin(&mut self, name: &str) {
        *self = Self { name: name.to_string(), last: std::mem::take(&mut self.last), ..Self::default() };
    }

    pub fn name(&self) -> String {
        self.name.clone()
    }

    /// Where each of the places starts.
    pub fn starts(&self) -> impl Iterator<Item = (String, Place)> + '_ {
        self.places.iter().map(|(file, (start, _))| (file.clone(), *start))
    }

    /// Takes in those of `told`, the places of `name` in `moved`, the file `file`, that are not known.
    pub fn add(&mut self, texts: &Texts<'_>, gaps: &Gaps<'_>, (file, moved, name): (&str, &Moved, &str), told: &Told) {
        // What `Self` stands for is not known where the name of a type in a header is not, and that name is a place itself.
        if name == "Self" {
            return;
        }
        let unknown: Vec<Span> = told.iter().filter(|(_, same)| *same == Same::Unknown).map(|(span, _)| *span).collect();
        if unknown.is_empty() {
            return;
        }
        let Some(targets) = gaps.targets_of(file) else { return };
        let at: Vec<usize> = unknown.iter().map(|(start, _)| byte_at(&moved.now, *start)).collect();
        let outside = texts.by_text(file).map_or_else(|| vec![false; at.len()], |(of, _)| of.are_outside(file, &at));
        let left: Vec<Span> = unknown.into_iter().zip(outside).filter(|(_, is_outside)| !is_outside).map(|(span, _)| span).collect();
        if left.is_empty() {
            return;
        }
        self.is_older |= gaps.of.beside(file) == Beside::Older;
        self.places.extend(left.into_iter().map(|span| (file.to_string(), span)));
        for target in targets {
            if !self.targets.contains(target) {
                self.targets.push(target.clone());
            }
        }
    }

    /// The same for the files that no text names, which nothing else looks at. What a name is there can be known, but not whether the file is compiled.
    pub fn add_unnamed(&mut self, texts: &Texts<'_>, gaps: &Gaps<'_>, world: &World<'_>, names: &BTreeSet<String>, told: &mut dyn FnMut(&str, &Moved, &str) -> Told) {
        let (files, are_all) = gaps.unnamed_files(texts.ws, world, names);
        self.is_cut |= !are_all;
        for (file, moved) in &files {
            for name in names {
                let mut told = told(file, moved, name);
                told.iter_mut().filter(|(_, same)| *same == Same::Yes).for_each(|(_, same)| *same = Same::Unknown);
                self.add(texts, gaps, (file, moved, name), &told);
            }
        }
    }

    /// Takes in those of `other`, the same question in another workspace.
    pub fn join(&mut self, other: Self) {
        if self.name.is_empty() {
            self.name = other.name;
        }
        self.places.extend(other.places);
        let new: Vec<NotIndexed> = other.targets.into_iter().filter(|target| !self.targets.contains(target)).collect();
        self.targets.extend(new);
        self.is_older |= other.is_older;
        self.is_cut |= other.is_cut;
    }

    /// Without those that the answer has.
    pub fn without(&mut self, known: &HashSet<(String, Place)>) {
        self.places.retain(|(file, (start, _))| !known.contains(&(file.clone(), *start)));
    }

    fn message(&self, what: &str, ws: &WorkspaceIndex) -> Option<String> {
        let name = &self.name;
        if self.places.is_empty() {
            return self.is_cut.then(|| format!("{what} may be incomplete. There are too many files beside the code that has no index to look for `{name}` in each."));
        }
        let lines: BTreeSet<(String, u32)> = self.places.iter().map(|(file, (start, _))| (file.clone(), start.0 + 1)).collect();
        let why = if self.is_older && self.targets.is_empty() { "The index has an older text of the code" } else { "There is no index of the code" };
        let targets = if self.targets.is_empty() { String::new() } else { format!(" {}", list_targets(&self.targets.iter().collect::<Vec<_>>())) };
        Some(format!("{what} may be incomplete. {why}, and `{name}` may be the same there: {}.{targets}", list_places(ws, &Vec::from_iter(lines))))
    }
}

impl IndexView {
    /// Tells the client which places the answer to `msg` leaves out, and keeps them for [`Self::possible_places`].
    pub(in crate::lsp) fn tell_possible(&mut self, msg: &Value, world: &World<'_>) {
        let possible = std::mem::take(&mut self.possible);
        let Some(what) = answer_to(msg) else {
            self.possible.last = possible.last;
            return;
        };
        let file = super::Asked::of(msg).file;
        let Some(ws) = world.mr.find_workspace_for_path(Path::new(&file)) else { return };
        self.messages.extend(possible.message(what, ws));
        let location = |(file, (start, end)): &(String, Span)| json!({ "uri": uri_of(file, world.ov), "range": range(*start, *end) });
        self.possible.last = match possible.places.is_empty() {
            true => Value::Null,
            false => json!({
                "method": msg["method"],
                "name": possible.name,
                "count": possible.places.len(),
                "places": possible.places.iter().take(MOST).map(location).collect::<Vec<_>>(),
            }),
        };
    }

    /// The places that the last answer about uses, implementations or callers left out, for a client that shows no messages. `null` when it had all.
    pub(crate) fn possible_places(&self) -> &Value {
        &self.possible.last
    }
}
