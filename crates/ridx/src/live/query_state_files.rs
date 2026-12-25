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
//! the text that was indexed.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ridx_format::{canonicalize_cached, WorkspaceIndex};
use ridx_syntax::name_res::{CrateId, CrateSnapshot, FileId};

use crate::overlay::OverlayManager;

use super::changed_texts::ChangedText;
use super::meta::LineIndex;
use super::parsed::{CachedParsed, AS_INDEXED};
use super::places::Places;
use super::query_loc::lookup_live_text;
use super::query_state::LiveEngine;
use super::v5_db::RidxV5ItemDb;

/// How many files are kept with their trees, of those as they were indexed and of those with another text.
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

    /// Makes the snapshot of unit `r_idx` again. The old one keeps the modules of other crates as they were found, those of a crate that
    /// was not read yet without names.
    pub(super) fn renew_snapshot(&mut self, ws: &WorkspaceIndex, r_idx: usize, fallback_fid: FileId) {
        self.snapshots.remove(&r_idx);
        self.aside.remove(&r_idx);
        self.ensure_snapshot(ws, r_idx, fallback_fid);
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
        let is_from_index = snap.is_indexed_only();
        self.snapshots.insert(r_idx, snap);
        if is_from_index {
            self.bind_macros_of_crates(ws, r_idx);
        }
    }

    /// Takes in the file `path` of unit `r_idx`, with the places of its definitions.
    pub(super) fn read_file_of(&mut self, ws: &WorkspaceIndex, r_idx: usize, path: &Path) -> Option<FileId> {
        let canon = canonicalize_cached(path);
        let file = self.ensure_file_id(ws, path, &canon, &HashMap::new(), None, None)?;
        super::query_unit::register_single_file_spans(ws, &self.src, &mut self.state, r_idx, file, &canon);
        Some(file)
    }

    /// The file that the crate of unit `r_idx` starts with.
    pub(super) fn ensure_root_file(&mut self, ws: &WorkspaceIndex, r_idx: usize) -> Option<FileId> {
        let root = self.state.metas[r_idx].root_rs_abs.clone()?;
        self.read_file_of(ws, r_idx, &root)
    }

    /// Tells the map of unit `r_idx`, made from the index alone, which crates its root names with `#[macro_use]`.
    fn bind_macros_of_crates(&mut self, ws: &WorkspaceIndex, r_idx: usize) {
        let Some(file) = self.ensure_root_file(ws, r_idx) else { return };
        if !self.src.files[file.0 as usize].text.contains("macro_use") {
            return;
        }
        let text = self.indexed(file, None);
        if let Some(snap) = self.snapshots.get_mut(&r_idx) {
            snap.put_ext_cache(std::mem::take(&mut self.shared_ext_cache));
            snap.bind_macros_of_crates(&RidxV5ItemDb::view(ws, &self.src, &self.state), text.tree());
            self.shared_ext_cache = snap.take_ext_cache();
        }
    }

    pub(super) fn ensure_file_id(
        &mut self,
        ws: &WorkspaceIndex,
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
        let recorded = canon.starts_with(&self.src.canon_root).then(|| ws.source_hash_for_file(&canon.to_string_lossy())).flatten();
        Some(self.src.add_file(ws, abs, canon, clean_text, recorded))
    }

    pub fn ensure_method_index(&mut self, ws: &WorkspaceIndex) {
        if !self.pending_method_shards.is_empty() {
            let newly = std::mem::take(&mut self.pending_method_shards);
            super::query_unit::extend_method_index(ws, &self.src, &self.state, &mut self.trait_method_names, &mut self.inherent_names_by_head, &newly);
        }
    }

    /// The file `fid` as it was indexed. For a question about the byte `focus`, a long file can be parsed around it only.
    pub(super) fn indexed(&mut self, fid: FileId, focus: Option<u32>) -> Arc<CachedParsed> {
        let known = self.indexed.get(&fid);
        if let Some(known) = known.filter(|text| text.is_enough(focus)) {
            return Arc::clone(known);
        }
        let file = &self.src.files[fid.0 as usize];
        let (text, lines) = if self.new_files.contains(&fid) { (Arc::default(), LineIndex::new("")) } else { (Arc::clone(&file.text), file.lines.clone()) };
        let focus = focus.filter(|_| known.is_none() && text.len() >= MIN_FOCUSED_LEN);
        let parsed = Arc::new(CachedParsed::indexed(fid, text, lines, focus));
        // The nodes of another tree have other numbers.
        if self.indexed.insert(fid, Arc::clone(&parsed)).is_some() {
            self.forget_fns(|key| key.file == fid && key.text == AS_INDEXED);
        }
        self.keep_few_files(fid);
        parsed
    }

    /// The file `fid` with `text`, which is open or on disk.
    pub(super) fn changed(&mut self, fid: FileId, text: &str) -> Arc<CachedParsed> {
        if let Some(known) = self.changed.get(&fid).filter(|known| *known.src == text) {
            return Arc::clone(known);
        }
        let indexed = self.indexed(fid, None);
        let mut parsed = CachedParsed::edited(text.to_string(), &indexed).beside(&indexed);
        if !parsed.has_indexed_items {
            // The map of the unit has the items of this text.
            parsed.places = Places::same(text.len());
        }
        let parsed = Arc::new(parsed);
        self.forget_fns(|key| key.file == fid && key.text != AS_INDEXED);
        self.changed.insert(fid, Arc::clone(&parsed));
        self.keep_few_files(fid);
        parsed
    }

    /// `current` with another text, for a question about what is not written yet.
    pub(super) fn another_text(&mut self, current: &CachedParsed, text: String) -> Arc<CachedParsed> {
        let indexed = self.indexed(current.file, None);
        Arc::new(CachedParsed::edited(text, if current.has_indexed_items { &indexed } else { current }).beside(&indexed))
    }

    /// The trees of all files that were ever asked about would stay for the whole session: past the bound that of `fid` does,
    /// and those with other items than the index, which each question about their unit needs.
    fn keep_few_files(&mut self, fid: FileId) {
        if self.indexed.len() > MAX_PARSED_FILES {
            self.indexed.retain(|&file, _| file == fid);
            self.forget_fns(|key| key.file != fid && key.text == AS_INDEXED);
        }
        if self.changed.len() > MAX_PARSED_FILES {
            self.changed.retain(|&file, text| file == fid || !text.has_indexed_items);
        }
    }

    /// The files of unit `r_idx` that have other items, in an open text or on disk, than the index. In the order of their numbers.
    pub(super) fn files_with_other_items(
        &mut self,
        ws: &WorkspaceIndex,
        r_idx: usize,
        manual: &HashMap<PathBuf, String>,
        overlays: Option<&OverlayManager>,
    ) -> Vec<Arc<CachedParsed>> {
        self.find_changed_files(ws, r_idx);
        let open = overlays.map_or_else(Vec::new, OverlayManager::open_file_paths);
        let documents = open.iter().filter(|path| !manual.contains_key(Path::new(path))).filter_map(|path| Some((Path::new(path), overlays?.get(path)?)));
        let edited = documents.filter(|(_, document)| document.is_dirty()).map(|(path, document)| (path, document.text.as_str()));
        let texts: Vec<(&Path, &str)> = manual.iter().map(|(path, text)| (path.as_path(), text.as_str())).chain(edited).collect();
        let new = self.open_new_files(ws, r_idx, (manual, overlays));
        let is_any_newer = self.src.files.iter().any(|file| file.newer.is_some());
        if texts.is_empty() && !is_any_newer && new.is_empty() {
            return new;
        }
        let root = self.state.metas[r_idx].source_root.clone().unwrap_or_else(|| self.src.ws_root.clone());
        let root = root.canonicalize().unwrap_or(root);
        let mut changed: Vec<Arc<CachedParsed>> = Vec::new();
        for (path, text) in texts {
            let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            let Some(fid) = path.starts_with(&root).then(|| self.ensure_file_id(ws, &path, &path, manual, overlays, None)).flatten() else { continue };
            if *self.src.files[fid.0 as usize].text != text && !self.new_files.contains(&fid) {
                changed.extend(Some(self.changed(fid, text)).filter(|text| !text.has_indexed_items));
            }
        }
        if is_any_newer {
            let open = manual.keys().map(PathBuf::as_path).chain(open.iter().map(Path::new)).map(canonicalize_cached).collect();
            changed.extend(self.files_changed_on_disk(r_idx, &root, &open));
        }
        changed.extend(new);
        changed.sort_by_key(|text| text.file);
        changed.dedup_by_key(|text| text.file);
        changed
    }

    /// Whether the map of unit `r_idx` has the items of `changed`. Those that an edit in the body of a function moved are taken
    /// to their places.
    pub(super) fn keeps_map(&mut self, r_idx: usize, changed: &[Arc<CachedParsed>]) -> bool {
        let asked = self.asked_left_out();
        let Some(krate) = self.dirty_crates.get_mut(&r_idx).filter(|krate| krate.left_out == asked) else { return false };
        if !krate.def_map.dirty_files.iter().copied().eq(changed.iter().map(|text| text.file)) {
            return false;
        }
        changed.iter().all(|text| {
            let Some(made_from) = self.state.changed_texts.get_mut(&(CrateId(r_idx as u32), text.file)) else { return false };
            if Arc::ptr_eq(&made_from.parsed, text) {
                return true;
            }
            let places = Places::between(made_from.parsed.tree(), text.tree());
            *made_from = ChangedText::new(Arc::clone(text));
            self.maps += 1;
            places.is_some_and(|places| krate.def_map.move_places(text.file, &|start, end| places.of(start, end)))
        })
    }
}
