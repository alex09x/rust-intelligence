/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The files of [`super::query_state::LiveEngine`]: which one a path is, its texts, and which of them have other items than
//! the text on disk.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ridx_format::WorkspaceIndex;
use ridx_syntax::name_res::{CrateId, CrateSnapshot, FileId};

use crate::overlay::OverlayManager;

use super::parsed::{CachedParsed, ON_DISK};
use super::places::Places;
use super::query_loc::lookup_live_text;
use super::query_state::LiveEngine;
use super::v5_db::RidxV5ItemDb;

/// How many files are kept with their trees, of those on disk and of those that are open.
const MAX_PARSED_FILES: usize = 64;
/// A file shorter than this is parsed whole.
const MIN_FOCUSED_LEN: usize = 1024;

impl LiveEngine {
    pub(super) fn resolve_root_fid(&self, r_idx: usize, fallback_fid: FileId) -> FileId {
        let meta = &self.state.metas[r_idx];
        meta.root_rs_abs
            .as_ref()
            .and_then(|p| self.src.lookup_abs_or_rel(meta.source_root.as_deref(), &p.to_string_lossy()))
            .or_else(|| self.src.lookup_abs_or_rel(meta.source_root.as_deref(), "src/lib.rs"))
            .or_else(|| self.src.lookup_abs_or_rel(meta.source_root.as_deref(), "src/main.rs"))
            .unwrap_or(fallback_fid)
    }

    pub(super) fn ensure_snapshot(&mut self, ws: &WorkspaceIndex, r_idx: usize, fallback_fid: FileId) {
        if self.snapshots.contains_key(&r_idx) {
            return;
        }
        let krate = CrateId(r_idx as u32);
        let has_v5 = !ws.readers()[r_idx].fn_sigs().is_empty();
        if !has_v5 {
            RidxV5ItemDb::view_mut(ws, &mut self.src, &mut self.state).ensure_crate_sources(r_idx, &mut self.loaded_dirs, &mut self.src_loaded);
        }
        let root_fid = self.resolve_root_fid(r_idx, fallback_fid);
        let ext_c = std::mem::take(&mut self.shared_ext_cache);
        let db = RidxV5ItemDb::view(ws, &self.src, &self.state);
        let snap = if has_v5 {
            CrateSnapshot::build_from_index_with_cache(&db, krate, ext_c).unwrap_or_else(|| CrateSnapshot::build_clean_for_query(&db, &self.src, krate, root_fid))
        } else {
            CrateSnapshot::build_clean_for_query(&db, &self.src, krate, root_fid)
        };
        self.shared_ext_cache = snap.take_ext_cache();
        self.snapshots.insert(r_idx, snap);
    }

    pub(super) fn ensure_file_id(
        &mut self,
        abs: &Path,
        canon: &Path,
        manual: &HashMap<PathBuf, String>,
        overlays: Option<&OverlayManager>,
        clean_hint: Option<&str>,
    ) -> Option<FileId> {
        if let Some(&fid) = self.src.by_abs.get(canon).or_else(|| self.src.by_abs.get(abs)) {
            return Some(fid);
        }
        let disk_text = clean_hint.map(str::to_owned).or_else(|| fs::read_to_string(canon).ok()).or_else(|| fs::read_to_string(abs).ok());
        let clean_text = match disk_text {
            Some(t) => t,
            None if lookup_live_text(abs, canon, manual, overlays).is_some() => String::new(),
            None => return None,
        };
        Some(self.src.upsert_canonical_file(abs, canon, clean_text))
    }

    pub fn ensure_method_index(&mut self, ws: &WorkspaceIndex) {
        if !self.pending_method_shards.is_empty() {
            let newly = std::mem::take(&mut self.pending_method_shards);
            super::query_unit::extend_method_index(ws, &self.src, &self.state, &mut self.trait_method_names, &mut self.inherent_names_by_head, &newly);
        }
    }

    /// The file `fid` as it is on disk. For a question about the byte `focus`, a long file can be parsed around it only.
    pub(super) fn saved(&mut self, fid: FileId, focus: Option<u32>) -> Arc<CachedParsed> {
        let known = self.saved.get(&fid);
        if let Some(known) = known.filter(|text| text.is_enough(focus)) {
            return Arc::clone(known);
        }
        let file = &self.src.files[fid.0 as usize];
        let focus = focus.filter(|_| known.is_none() && file.text.len() >= MIN_FOCUSED_LEN);
        let parsed = Arc::new(CachedParsed::saved(fid, Arc::clone(&file.text), file.lines.clone(), focus));
        // The nodes of another tree have other numbers.
        if self.saved.insert(fid, Arc::clone(&parsed)).is_some() {
            self.forget_fns(|key| key.file == fid && key.text == ON_DISK);
        }
        self.keep_few_files(fid);
        parsed
    }

    /// The file `fid` with the text that is open.
    pub(super) fn unsaved(&mut self, fid: FileId, text: &str) -> Arc<CachedParsed> {
        if let Some(known) = self.unsaved.get(&fid).filter(|known| *known.src == text) {
            return Arc::clone(known);
        }
        let mut parsed = CachedParsed::edited(text.to_string(), &self.saved(fid, None));
        if !parsed.has_disk_items {
            // The map of the unit has the items of this text.
            parsed.places = Places::same(text.len());
        }
        let parsed = Arc::new(parsed);
        self.forget_fns(|key| key.file == fid && key.text != ON_DISK);
        self.unsaved.insert(fid, Arc::clone(&parsed));
        self.keep_few_files(fid);
        parsed
    }

    /// `current` with another text, for a question about what is not written yet.
    pub(super) fn another_text(&mut self, current: &CachedParsed, text: String) -> Arc<CachedParsed> {
        Arc::new(if current.has_disk_items { CachedParsed::edited(text, &self.saved(current.file, None)) } else { CachedParsed::edited(text, current) })
    }

    /// The trees of all files that were ever asked about would stay for the whole session: past the bound that of `fid` does,
    /// and those with other items than on disk, which each question about their unit needs.
    fn keep_few_files(&mut self, fid: FileId) {
        if self.saved.len() > MAX_PARSED_FILES {
            self.saved.retain(|&file, _| file == fid);
            self.forget_fns(|key| key.file != fid && key.text == ON_DISK);
        }
        if self.unsaved.len() > MAX_PARSED_FILES {
            self.unsaved.retain(|&file, text| file == fid || !text.has_disk_items);
        }
    }

    /// The open files of unit `r_idx` that have other items than on disk, in the order of their numbers.
    pub(super) fn files_with_other_items(&mut self, r_idx: usize, manual: &HashMap<PathBuf, String>, overlays: Option<&OverlayManager>) -> Vec<Arc<CachedParsed>> {
        let open = overlays.map_or_else(Vec::new, OverlayManager::open_file_paths);
        let documents = open.iter().filter(|path| !manual.contains_key(Path::new(path))).filter_map(|path| Some((Path::new(path), overlays?.get(path)?)));
        let edited = documents.filter(|(_, document)| document.is_dirty()).map(|(path, document)| (path, document.text.as_str()));
        let texts: Vec<(&Path, &str)> = manual.iter().map(|(path, text)| (path.as_path(), text.as_str())).chain(edited).collect();
        if texts.is_empty() {
            return Vec::new();
        }
        let root = self.state.metas[r_idx].source_root.clone().unwrap_or_else(|| self.src.ws_root.clone());
        let root = root.canonicalize().unwrap_or(root);
        let mut changed: Vec<Arc<CachedParsed>> = Vec::new();
        for (path, text) in texts {
            let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            let Some(fid) = path.starts_with(&root).then(|| self.ensure_file_id(&path, &path, manual, overlays, None)).flatten() else { continue };
            if *self.src.files[fid.0 as usize].text != text {
                changed.extend(Some(self.unsaved(fid, text)).filter(|text| !text.has_disk_items));
            }
        }
        changed.sort_by_key(|text| text.file);
        changed.dedup_by_key(|text| text.file);
        changed
    }

    /// Whether the map of unit `r_idx` has the items of `changed`. Those that an edit in the body of a function moved are taken
    /// to their places.
    pub(super) fn keeps_map(&mut self, r_idx: usize, changed: &[Arc<CachedParsed>]) -> bool {
        let Some(krate) = self.dirty_crates.get_mut(&r_idx) else { return false };
        if !krate.def_map.dirty_files.iter().copied().eq(changed.iter().map(|text| text.file)) {
            return false;
        }
        changed.iter().all(|text| {
            let Some(made_from) = self.state.changed_texts.get_mut(&(CrateId(r_idx as u32), text.file)) else { return false };
            if Arc::ptr_eq(made_from, text) {
                return true;
            }
            let places = Places::between(&made_from.tree(), &text.tree());
            *made_from = Arc::clone(text);
            self.maps += 1;
            places.is_some_and(|places| krate.def_map.move_places(text.file, &|start, end| places.of(start, end)))
        })
    }
}
