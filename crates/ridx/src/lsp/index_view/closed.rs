/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The files of the workspace that no answer of the index leads to: a use may be in one that changed on disk since it was indexed, or
//! at a name that stood for nothing then.

use super::calls::called_in;
use super::macro_bodies::macro_around;
use super::names_left_out::{stamp, Stamp};
use super::places::{byte_of, place, Place};
use super::typed::{name_of, Same, Texts, Told, Uses};
use super::uses::{is_keyword, text_of};
use super::uses_left_out::Left;
use super::without_index::name_to_look_for;
use super::{byte_at, edited, Asked, Files, IndexView, World};
use crate::live::new_files::other_place_of;
use crate::lsp::editing::declared_files::has_word;
use crate::lsp::in_threads::in_threads;
use crate::lsp::is_new_file;
use crate::lsp::navigation::handle_references;
use crate::lsp::position_converter::{Moved, OnDisk, PositionConverter};
use crate::overlay::OverlayManager;
use ridx_format::{join_resolving_overlap, raw_names, WorkspaceIndex};
use ridx_syntax::{use_leaves, SyntaxKind};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Files with the hash that the index has of the text of each.
type Hashes = Arc<Vec<(String, u64)>>;

/// How long the questions that come are answered from one look at the files, unless the client reports a change. A call tree is hundreds of them.
pub(super) const FRESH: Duration = Duration::from_secs(1);

/// The files of the crates of a workspace. Kept until another index is loaded.
#[derive(Default)]
pub(super) struct Sources {
    /// By the folder of the workspace, with the index that they are of.
    of: HashMap<PathBuf, (IndexId, Hashes)>,
    /// What they had on disk when they were looked at, and when that was.
    seen: HashMap<u64, (Instant, Arc<Changed>)>,
    /// Counts the looks, and the times that a change was reported.
    pub number: u64,
}

/// What tells an index from the one before, which was loaded for the same workspace.
pub(super) type IndexId = (u64, u64);

pub(super) fn id_of(ws: &WorkspaceIndex) -> IndexId {
    (ws.instance_id(), ws.generation())
}

pub(super) fn root_of(ws: &WorkspaceIndex) -> &Path {
    ws.workspace_root().unwrap_or(Path::new(""))
}

/// How many workspaces are kept. A server has one, or a few.
pub(super) const WORKSPACES: usize = 8;

/// The files that have another text on disk than the one that was indexed.
#[derive(Default)]
pub(super) struct Changed {
    pub moved: Vec<(String, Arc<Moved>)>,
    /// Those whose indexed text is not known, each with when it was written and its length.
    unknown: Vec<(String, Option<Stamp>)>,
    /// The roots of targets that the index does not have.
    pub targets: BTreeSet<PathBuf>,
}

impl Changed {
    /// The files that have another text now.
    pub fn files(&self) -> impl Iterator<Item = &String> {
        self.moved.iter().map(|(file, _)| file).chain(self.unknown.iter().map(|(file, _)| file))
    }

    /// Whether `file` took the place of one that is gone: `caller/mod.rs` that of `caller.rs`, or the other way round. The same `mod` line leads to both.
    fn has_moved_to(&self, file: &str) -> bool {
        other_place_of(Path::new(file)).is_some_and(|other| self.moved.iter().any(|(of, moved)| moved.now.is_empty() && Path::new(of) == other))
    }

    /// Whether the same files have the same texts in `other`.
    pub fn is_same(&self, other: &Self) -> bool {
        let mut pairs = self.moved.iter().zip(&other.moved);
        let are_same = self.unknown == other.unknown && self.targets == other.targets && self.moved.len() == other.moved.len();
        are_same && pairs.all(|((file, one), (of, other))| file == of && (Arc::ptr_eq(one, other) || one.now == other.now))
    }
}

impl Sources {
    pub fn of(&mut self, ws: &WorkspaceIndex) -> Hashes {
        let (root, id) = (root_of(ws), id_of(ws));
        if let Some((_, files)) = self.of.get(root).filter(|(known, _)| *known == id) {
            return Arc::clone(files);
        }
        if self.of.len() >= WORKSPACES {
            self.of.clear();
        }
        self.seen.remove(&ws.instance_id());
        let files = Arc::new(sources(ws));
        self.of.insert(root.to_path_buf(), (id, Arc::clone(&files)));
        files
    }

    /// Which files changed on disk. All of the answer to a question goes by one look at them.
    pub fn changed(&mut self, ws: &WorkspaceIndex, conv: &mut PositionConverter) -> Arc<Changed> {
        let files = self.of(ws);
        if let Some((_, seen)) = self.seen.get(&ws.instance_id()) {
            return Arc::clone(seen);
        }
        let mut all = Changed { targets: new_targets(ws, &files, conv), ..Changed::default() };
        for (file, hash) in conv.not_as_indexed(&files) {
            match conv.on_disk_beside(ws, file, *hash) {
                OnDisk::Moved(moved) => all.moved.push((file.clone(), moved)),
                OnDisk::Unknown => all.unknown.push((file.clone(), stamp(file))),
                OnDisk::Indexed => {}
            }
        }
        let all = Arc::new(all);
        self.number += 1;
        self.seen.insert(ws.instance_id(), (Instant::now(), Arc::clone(&all)));
        all
    }

    /// What the last look saw.
    pub fn seen(&self, ws: &WorkspaceIndex) -> Option<&Arc<Changed>> {
        self.seen.get(&ws.instance_id()).map(|(_, seen)| seen)
    }

    /// Starts a question.
    fn begin(&mut self) {
        self.seen.retain(|_, (at, _)| at.elapsed() < FRESH);
    }

    fn look_again(&mut self) {
        self.number += 1;
        self.seen.clear();
    }
}

fn sources(ws: &WorkspaceIndex) -> Vec<(String, u64)> {
    // By the folder that a unit has its files in, and as it names them. The units of a package have many in common.
    let mut files = BTreeSet::new();
    for (idx, reader) in ws.readers().iter().enumerate().filter(|&(idx, _)| !ws.is_reader_external(idx)) {
        if let Some(root) = ws.source_root_at(idx).or(ws.workspace_root()) {
            files.extend((0..reader.files_count()).map(|file| (root, reader.get_file(file))));
        }
    }
    let named = in_threads(&Vec::from_iter(files), |(root, file)| {
        let name = name_of(&join_resolving_overlap(root, Path::new(file)));
        ws.compiled_hash(&name).map(|hash| (name, hash))
    });
    named.into_iter().flatten().collect::<BTreeMap<_, _>>().into_iter().collect()
}

/// The folders of a package where each file is the root of a target of its own.
const TARGETS: [&str; 4] = ["tests", "examples", "benches", "src/bin"];

/// The files there that the index does not have, as a test that was just written. No `mod` line leads to one. `known`: the ones that it has.
fn new_targets(ws: &WorkspaceIndex, known: &[(String, u64)], conv: &mut PositionConverter) -> BTreeSet<PathBuf> {
    let own = (0..ws.crate_count()).filter(|&unit| !ws.is_reader_external(unit));
    let packages: BTreeSet<&Path> = own.filter_map(|unit| ws.source_root_at(unit)).collect();
    let inside = |folder: PathBuf| std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path());
    let all = packages.into_iter().flat_map(|package| TARGETS.map(|folder| package.join(folder))).flat_map(inside);
    // Cargo leaves out what starts with a dot.
    let is_seen = |path: &PathBuf| !path.file_name().is_some_and(|name| name.to_string_lossy().starts_with('.'));
    let files = all.filter(is_seen).map(|path| if path.extension().is_some() { path } else { path.join("main.rs") });
    let mut is_new = |file: &PathBuf| {
        let name = name_of(file);
        known.binary_search_by(|(file, _)| file.as_str().cmp(&name)).is_err() && file.is_file() && conv.recorded(ws, &name).is_none()
    };
    files.filter(|file| file.extension().is_some_and(|extension| extension == "rs") && is_new(file)).collect()
}

pub(super) fn has_name(text: &str, name: &str) -> bool {
    raw_names::places(text, name).next().is_some()
}

/// Adds to `files` the ones of `changed` that are not open and have the name `name`. Answers one that has it and whose indexed text is not known.
pub(super) fn add_changed<'s>(files: &mut Files, changed: &'s Changed, name: &str, world: &mut World<'_>) -> Option<&'s str> {
    let named = changed.moved.iter().filter(|(file, moved)| world.ov.get(file).is_none() && has_name(&moved.now, name));
    for (file, moved) in named {
        files.entry(file.clone()).or_insert_with(|| Arc::clone(moved));
    }
    let mut unknown = changed.unknown.iter().map(|(file, _)| file).filter(|file| world.ov.get(file).is_none());
    unknown.find(|file| world.conv.text_of(file).is_some_and(|text| has_name(&text, name))).map(String::as_str)
}

/// The requests about an item that has uses in other files, or is declared there.
const ABOUT_ALL: [&str; 6] = [
    "callHierarchy/incomingCalls",
    "callHierarchy/outgoingCalls",
    "textDocument/implementation",
    "textDocument/prepareCallHierarchy",
    "textDocument/references",
    "textDocument/rename",
];

impl IndexView {
    /// The client reported that files changed.
    pub(in crate::lsp) fn look_again(&mut self) {
        self.sources.look_again();
        self.text_crates.look_again();
    }

    /// The question about the uses of what `msg` asks for the definition of, where a file that was indexed is gone: another can declare it now.
    pub(in crate::lsp) fn of_gone(&mut self, msg: &Value, world: World<'_>) -> Option<Value> {
        self.sources.begin();
        let ws = world.mr.find_workspace_for_path(Path::new(&Asked::of(msg).file))?;
        self.sources.changed(ws, world.conv).moved.iter().any(|(_, moved)| moved.now.is_empty()).then(|| {
            let mut msg = msg.clone();
            msg["method"] = json!("textDocument/references");
            msg
        })
    }

    /// The one place where new text declares the item that `question` asks the uses of.
    pub(in crate::lsp) fn declared_now(&mut self, question: &Value, world: World<'_>) -> Value {
        let found = self.all_uses(question, world, &|msg, mr, ov, conv| Ok(handle_references(msg, mr.doc_ws(msg), ov, conv)), &mut Left::default());
        let mut declared = std::mem::take(&mut self.declared);
        declared.dedup();
        found.ok().and(<[Value; 1]>::try_from(declared).ok()).map_or(Value::Null, |[place]| place)
    }

    /// The files that are not open and have a name that `msg` is about in a text that the index does not have: those that were saved since, and new
    /// ones. They are to be open while the question is answered.
    pub(in crate::lsp) fn unread(&mut self, msg: &Value, world: World<'_>) -> Vec<String> {
        self.sources.begin();
        if msg["method"] == "textDocument/rename" {
            // Its edits are for the texts of now.
            self.sources.look_again();
        }
        let asked = Asked::of(msg);
        let ws = world.mr.find_workspace_for_path(Path::new(&asked.file));
        let Some(ws) = ws.filter(|_| ABOUT_ALL.contains(&msg["method"].as_str().unwrap_or_default())) else { return Vec::new() };
        let changed = self.sources.changed(ws, world.conv);
        let mut names = names_asked(msg, &asked, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }).unwrap_or_default();
        names.extend(names_behind(&text_of(&asked, &mut World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }), &names));
        let is_closed = |file: &&String| world.ov.get(file).is_none();
        let named = changed.moved.iter().filter(|(_, moved)| names.iter().any(|name| has_name(&moved.now, name)));
        let mut found: BTreeSet<String> = named.map(|(file, _)| file).filter(is_closed).cloned().collect();
        for name in &names {
            let others = self.left_out.files(ws, &mut self.sources, name);
            // Not a module for another platform. The line of one that was moved is indexed, too.
            let is_new = |file: &String| self.left_out.is_new(file) && (changed.has_moved_to(file) || is_new_file(ws, file, world.ov));
            found.extend(others.into_iter().filter(|file| is_closed(&file) && is_new(file)));
        }
        // A line that nobody saved can lead to a file that the index does not have.
        let led_to = self.led_to_now(ws, &edited(world.mr, world.ov), &world);
        let is_new = |file: &String| world.ov.get(file).is_none() && ws.compiled_hash(file).is_none();
        let has_name = |file: &String| world.conv.text_of(file).is_some_and(|text| names.iter().any(|name| has_name(&text, name)));
        found.extend(led_to.into_keys().filter(is_new).filter(has_name));
        found.into_iter().collect()
    }
}

/// The names of the items that a `use … as` in `text` gives one of `names`.
fn names_behind(text: &str, names: &[String]) -> Vec<String> {
    if !has_word(text, "as") {
        return Vec::new();
    }
    let tree = ridx_syntax::parse(text);
    let own = |name: Range<usize>| raw_names::of_token(&text[name]).to_string();
    let leaves = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == SyntaxKind::Use).flat_map(|node| use_leaves(&tree, node));
    leaves.filter(|leaf| leaf.alias.clone().is_some_and(|alias| names.contains(&own(alias)))).filter_map(|leaf| leaf.path.last().cloned()).map(own).collect()
}

/// The name of the item that `msg` asks about, or the ones that a function calls.
fn names_asked(msg: &Value, asked: &Asked, mut world: World<'_>) -> Option<Vec<String>> {
    let text = text_of(asked, &mut world);
    let item = &msg["params"]["item"];
    if msg["method"] == "callHierarchy/outgoingCalls" {
        let at = place(&item["selectionRange"]["start"])?;
        return Some(called_in(&text, byte_at(&text, at)));
    }
    if let Some(name) = item["name"].as_str() {
        return Some(vec![name.to_string()]);
    }
    let (files, at) = (edited(world.mr, world.ov), asked.at?);
    let word = raw_names::token_at(&text, byte_at(&text, at))?;
    let texts = Texts { ws: world.mr.find_workspace_for_path(Path::new(&asked.file))?, now: world.ov, files: &files };
    let name = name_to_look_for(asked, (at, &text, word.start), &texts, &text[word.clone()]).filter(|name| !is_keyword(name))?;
    Some(vec![name])
}

impl Uses<'_> {
    /// The uses of an item that is new in the files that have the text which was indexed.
    pub fn in_indexed_text(&self, sources: &[(String, u64)], ov: &OverlayManager, conv: &mut PositionConverter) -> Vec<(String, Moved, Told)> {
        let mut found = Vec::new();
        for (file, _) in sources.iter().filter(|(file, _)| !self.texts.files.contains_key(file) && self.can_be_in(file)) {
            let text = ov.get(file).map(|open| open.text.clone()).or_else(|| conv.text_of(file));
            let Some(text) = text.filter(|text| has_name(text, self.name)) else { continue };
            let moved = Moved::new(text.clone(), text);
            let uses = self.in_indexed_lines(file, &moved, conv);
            if !uses.is_empty() {
                found.push((file.clone(), moved, uses));
            }
        }
        found
    }

    /// The same on the lines of `moved`, the file `file`, that have the text which was indexed. The index does not know what the name is there, or
    /// knows what it was before: a new item hides what a `*` or the prelude gives, and a new method is found before the one of a trait.
    pub fn in_indexed_lines(&self, file: &str, moved: &Moved, conv: &mut PositionConverter) -> Told {
        let mut uses = self.told(file, moved, |line, _| moved.line_before(line).is_some(), conv);
        let tree = uses.iter().any(|(_, same)| *same == Same::Unknown).then(|| ridx_syntax::parse(&moved.now));
        // What no compiled code tells is only looked at in a macro, as for an item of the index.
        let is_unknown = |start: Place| {
            let (files, line) = (self.texts.ws.resolved_reader_file_ids(file), moved.now.lines().nth(start.0 as usize).unwrap_or_default());
            let before = (moved.line_before(start.0).map_or(0, |line| line + 1), line[..byte_of(line, start.1)].chars().count() as u32 + 1);
            let is_in_macro = tree.as_ref().is_some_and(|tree| macro_around(tree, byte_at(&moved.now, start)).is_some());
            is_in_macro && !self.texts.ws.is_known_at(&files, before, self.name)
        };
        uses.retain(|((start, _), same)| *same != Same::No && (*same != Same::Unknown || is_unknown(*start)));
        uses
    }
}

#[cfg(test)]
mod tests {
    use super::names_behind;

    #[test]
    fn the_item_behind_another_name() {
        let text = "use one::{first as mine, second as/* the other */yours};\nuse one::third;\n";
        let behind = |name: &str| names_behind(text, &[name.to_string()]);
        assert_eq!([behind("mine"), behind("yours"), behind("third"), behind("first")], [vec!["first".to_string()], vec!["second".to_string()], vec![], vec![]]);
        assert!(names_behind("fn mine() {}\n", &["mine".to_string()]).is_empty());
    }
}
