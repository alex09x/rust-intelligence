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

use super::macro_bodies::macro_around;
use super::places::{byte_of, Place};
use super::typed::{name_of, Same, Told, Uses};
use super::{byte_at, Files, World};
use crate::lsp::position_converter::{Moved, OnDisk, PositionConverter};
use crate::overlay::OverlayManager;
use ridx_format::{join_resolving_overlap, raw_names, WorkspaceIndex};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

/// The files of the crates of a workspace, each with the hash that the index has of its text. Kept until another index is loaded.
#[derive(Default)]
pub(super) struct Sources {
    of: Option<(u64, u64)>,
    files: Arc<Vec<(String, u64)>>,
}

impl Sources {
    pub fn of(&mut self, ws: &WorkspaceIndex) -> Arc<Vec<(String, u64)>> {
        let key = Some((ws.instance_id(), ws.generation()));
        if self.of != key {
            (self.of, self.files) = (key, Arc::new(sources(ws)));
        }
        Arc::clone(&self.files)
    }
}

fn sources(ws: &WorkspaceIndex) -> Vec<(String, u64)> {
    let mut all = BTreeSet::new();
    for (idx, reader) in ws.readers().iter().enumerate().filter(|&(idx, _)| !ws.is_reader_external(idx)) {
        if let Some(root) = ws.source_root_at(idx).or(ws.workspace_root()) {
            all.extend((0..reader.files_count()).map(|file| join_resolving_overlap(root, Path::new(reader.get_file(file)))));
        }
    }
    let names: BTreeSet<String> = all.iter().map(|path| name_of(path)).collect();
    names.into_iter().filter_map(|file| ws.source_hash_for_file(&file).map(|hash| (file, hash))).collect()
}

fn has_name(text: &str, name: &str) -> bool {
    raw_names::places(text, name).next().is_some()
}

/// Adds to `files` the ones that are not open, have the name `name` and another text on disk than the one that was indexed. Answers one
/// that has the name and whose indexed text is not known.
pub(super) fn add_changed<'s>(files: &mut Files, (ws, sources): (&WorkspaceIndex, &'s [(String, u64)]), name: &str, world: &mut World<'_>) -> Option<&'s str> {
    let mut unknown = None;
    for (file, hash) in sources {
        if files.contains_key(file) || world.ov.get(file).is_some() {
            continue;
        }
        match world.conv.on_disk_beside(ws, file, *hash) {
            OnDisk::Moved(moved) if has_name(&moved.now, name) => _ = files.insert(file.clone(), moved),
            OnDisk::Unknown if world.conv.text_of(file).is_some_and(|text| has_name(&text, name)) => unknown = Some(file.as_str()),
            _ => {}
        }
    }
    unknown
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
