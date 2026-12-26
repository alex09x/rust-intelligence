/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Files that their crate leaves out: `#[cfg(windows)] mod made;` for another platform, a module behind a feature that is off, or a file with
//! `#![cfg(…)]` in it. To the rest of the crate they are not there. For the questions about such a file it is a module, and its names stand for
//! what its own text declares. So the crate has two maps in turn, for one request can ask about both.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ridx_format::{canonicalize_cached, WorkspaceIndex};
use ridx_syntax::name_res::{CrateId, FileId, ModuleId};

use super::changed_texts::ChangedText;
use super::new_files::{place_of, Open, MAX_DEPTH};
use super::parsed::CachedParsed;
use super::query::LiveDb;
use super::query_cfg::leaves_itself_out;
use super::query_state::{CachedDirtyCrate, LiveEngine, Strays};
use super::v5_db::RidxV5ItemDb;
use crate::overlay::OverlayManager;

/// The map of a unit that the last question did not take, with the texts that it was made from.
pub(super) struct Aside {
    krate: CachedDirtyCrate,
    texts: BTreeMap<(CrateId, FileId), ChangedText>,
}

/// New files that are in the map of their unit together, whichever is asked about (see [`LiveDb::ask_together`]).
#[derive(Default)]
pub(super) struct Together {
    /// The files with their texts, by the unit of each.
    texts: Vec<(usize, Arc<CachedParsed>)>,
    /// The files of each unit that have other items than the index. No text changes meanwhile.
    other_items: Option<HashMap<usize, Vec<Arc<CachedParsed>>>>,
}

impl Together {
    pub(super) fn known(&self, unit: usize) -> Option<Vec<Arc<CachedParsed>>> {
        self.other_items.as_ref()?.get(&unit).cloned()
    }

    pub(super) fn keep(&mut self, unit: usize, changed: &[Arc<CachedParsed>]) {
        if let Some(known) = self.other_items.as_mut() {
            known.entry(unit).or_insert_with(|| changed.to_vec());
        }
    }
}

impl LiveDb {
    /// Takes those of `files` that the index does not have into the map of their crate together, until this is called with none. Asked about one
    /// after the other each would need a map of its own.
    pub fn ask_together(&mut self, ws: &WorkspaceIndex, files: &[&str], overlays: Option<&OverlayManager>) {
        self.sync_engine(ws);
        let Some(engine) = self.engine.as_mut() else { return };
        engine.together = Together::default();
        let (mut together, open) = (Vec::new(), (&self.manual_overlays, overlays));
        for file in files {
            let Some((unit, id, canon)) = engine.locate_and_parse_file(ws, Path::new(file), open.0, open.1) else { continue };
            let own = engine.parsed.clone().filter(|text| engine.new_files.contains(&id) && !text.has_indexed_items);
            let Some(own) = own else { continue };
            let around = engine.unindexed_around(ws, &canonicalize_cached(&canon), open);
            for text in around.into_iter().chain([own]) {
                if !together.iter().any(|(_, known): &(usize, Arc<CachedParsed>)| known.file == text.file) {
                    together.push((unit, text));
                }
            }
        }
        engine.together = Together { texts: together, other_items: (!files.is_empty()).then(HashMap::new) };
    }
}

impl LiveEngine {
    /// The new files that the map of `unit` has for a question about `asked`, a new file at `path`: that one with the modules around it, and those that
    /// are asked about with it.
    pub(super) fn asked_texts(&mut self, ws: &WorkspaceIndex, unit: usize, (asked, path): (Option<Arc<CachedParsed>>, &Path), open: Open<'_>) -> Vec<Arc<CachedParsed>> {
        let mut texts: Vec<_> = self.together.texts.iter().filter(|(of, _)| *of == unit).map(|(_, text)| Arc::clone(text)).collect();
        let Some(asked) = asked else { return texts };
        if self.new_files.contains(&asked.file) {
            texts.extend(self.unindexed_around(ws, &canonicalize_cached(path), open));
        }
        texts.push(asked);
        texts
    }

    /// Whether a line of `file` itself, such as `#![cfg(windows)]`, leaves it out of `unit`.
    pub(super) fn leaves_itself_out(&self, ws: &WorkspaceIndex, file: &Path, open: Open<'_>, unit: usize) -> bool {
        let text = self.text_now(file, open).filter(|text| text.contains("#!") && text.contains("cfg"));
        text.is_some_and(|text| leaves_itself_out(&ridx_syntax::parse(&text), &RidxV5ItemDb::view(ws, &self.src, &self.state), CrateId(unit as u32)))
    }

    /// The unit of `file`, one that the index has nothing in, as of a file that left itself out: the hash of its text alone, or an empty crate
    /// that it is the root of.
    pub(super) fn unit_without_items(&mut self, ws: &WorkspaceIndex, file: &Path) -> Option<usize> {
        let Some(units) = self.state.units_of(&self.src, file) else { return self.unit_by_folder(ws, file) };
        let is_empty = |&(unit, _): &(usize, u32)| {
            let root = self.state.metas[unit].root_rs_abs.as_deref();
            ws.readers()[unit].definitions().len() <= 1 && root.is_some_and(|root| root == file || canonicalize_cached(root) == file)
        };
        units.iter().all(is_empty).then(|| units[0].0)
    }

    /// The file that is left out and that the question is about, if it is about one.
    pub(super) fn asked_left_out(&self) -> Option<FileId> {
        if let Some((_, first)) = self.together.texts.first() {
            return Some(first.file);
        }
        self.parsed.as_ref().map(|asked| asked.file).filter(|file| self.left_out.contains(file))
    }

    /// The modules around `file`, one that the index does not have, that it has nothing of either: those of a folder that is left out.
    pub(super) fn unindexed_around(&mut self, ws: &WorkspaceIndex, file: &Path, open: Open<'_>) -> Vec<Arc<CachedParsed>> {
        let (mut around, mut folder) = (Vec::new(), place_of(file).map(|(folder, _)| folder.to_path_buf()));
        while let Some(module) = folder.filter(|folder| around.len() < MAX_DEPTH && folder.starts_with(&self.src.canon_root) && !folder.join("Cargo.toml").is_file()) {
            // `extra/mod.rs`, or `extra.rs` beside the folder.
            let beside = module.file_name().map(|name| module.with_file_name(format!("{}.rs", name.to_string_lossy())));
            let mut parents = [Some(module.join("mod.rs")), beside].into_iter().flatten().filter(|parent| parent != file);
            let Some((parent, text)) = parents.find_map(|parent| self.text_now(&parent, open).map(|text| (parent, text))) else { break };
            if self.is_in_index(ws, &parent) && self.unit_without_items(ws, &parent).is_none() {
                break;
            }
            let Some(id) = self.ensure_file_id(ws, &parent, &parent, open.0, open.1, None) else { break };
            self.mark_new(id);
            around.extend(Some(self.changed(id, &text)).filter(|text| !text.has_indexed_items));
            folder = module.parent().map(Path::to_path_buf);
        }
        around
    }

    /// Adds to `changed` the files of a crate of the standard library that have private items for the ones asked about: those of the modules
    /// that these name, those of their own folder, and the root. No index has these items. The whole of `core` would take seconds.
    pub(super) fn add_named_in_std(&mut self, r_idx: usize, changed: &mut Vec<Arc<CachedParsed>>, strays: &Strays) {
        if !self.state.metas[r_idx].is_sysroot {
            return;
        }
        let Some(tree) = self.snapshots.get(&r_idx).map(|snapshot| &snapshot.mod_tree) else { return };
        let asked: Vec<&Arc<CachedParsed>> = changed.iter().filter(|text| strays.asked.contains(&text.file)).collect();
        let folder_of = |text: &&Arc<CachedParsed>| self.src.path_of(text.file).parent().map(Path::to_path_buf);
        let folders: Vec<PathBuf> = asked.iter().filter_map(folder_of).filter(|folder| !folder.ends_with("src")).collect();
        let is_named = |name: &str| !name.is_empty() && asked.iter().any(|text| text.src.contains(&format!("{name}::")));
        let is_near = |file: &Path| folders.iter().any(|folder| file.starts_with(folder));
        let is_wanted = |at: usize, file: FileId| at == 0 || is_named(tree.name(ModuleId(at as u32))) || is_near(&self.src.path_of(file));
        let in_files = tree.modules.iter().enumerate().filter(|(_, module)| module.file.is_some());
        let mut files: Vec<FileId> = in_files.filter(|(at, module)| is_wanted(*at, module.file)).map(|(_, module)| module.file).collect();
        files.sort_unstable();
        files.dedup();
        files.retain(|file| !changed.iter().any(|text| text.file == *file));
        changed.extend(files.into_iter().filter_map(|file| self.new_text(file, (&HashMap::new(), None))).collect::<Vec<_>>());
        changed.sort_by_key(|text| text.file);
    }

    /// Takes the map of unit `r_idx` that has the items of `changed`, when that is the one set aside, and sets the last one aside. Without a file
    /// that is left out there is one map: each edit makes the next.
    pub(super) fn change_maps(&mut self, r_idx: usize, changed: &[Arc<CachedParsed>]) {
        let asked = self.asked_left_out();
        let is_it = |krate: &CachedDirtyCrate| {
            let own = krate.def_map.dirty_files.iter().filter(|file| !krate.reached.contains(file));
            krate.left_out == asked && own.copied().eq(changed.iter().map(|text| text.file))
        };
        let last = self.dirty_crates.get(&r_idx);
        let is_needed = asked.is_some() || self.aside.contains_key(&r_idx) || last.is_some_and(|krate| krate.left_out.is_some());
        if !is_needed || last.map_or(changed.is_empty(), is_it) {
            return;
        }
        let aside = self.set_aside(r_idx);
        self.take(r_idx, aside.filter(|aside| is_it(&aside.krate)));
    }

    /// Sets the map of unit `r_idx` aside. Answers the one that was there.
    fn set_aside(&mut self, r_idx: usize) -> Option<Aside> {
        let last = self.aside.remove(&r_idx);
        if let Some(krate) = self.dirty_crates.remove(&r_idx) {
            let (texts, others) = std::mem::take(&mut self.state.changed_texts).into_iter().partition(|((unit, _), _)| unit.0 as usize == r_idx);
            self.state.changed_texts = others;
            self.aside.insert(r_idx, Aside { krate, texts });
        }
        last
    }

    fn take(&mut self, r_idx: usize, map: Option<Aside>) {
        if let Some(Aside { krate, texts }) = map {
            self.dirty_crates.insert(r_idx, krate);
            self.state.changed_texts.extend(texts);
        }
    }

    /// Sets the maps aside that other units than `r_idx` have for a question about a file that is left out. To the code of `r_idx` such a file is not
    /// there, and of a library, whose files are read in this way, the map hides what the index has of the file.
    pub(super) fn set_others_aside(&mut self, r_idx: usize) {
        let others: Vec<usize> = self.dirty_crates.iter().filter(|(unit, krate)| **unit != r_idx && krate.left_out.is_some()).map(|(unit, _)| *unit).collect();
        for unit in others {
            let last = self.set_aside(unit);
            self.take(unit, last.filter(|last| last.krate.left_out.is_none()));
        }
    }
}
