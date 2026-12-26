/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What [`super::query::LiveDb`] keeps between two requests: snapshots of the crates asked about, the maps of those with
//! new items, the texts of files with their trees, and the functions whose types were worked out.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ridx_format::{canonicalize_cached, WorkspaceIndex};
use ridx_syntax::name_res::{CrateDefMap, CrateId, CrateSnapshot, ExtScopeCache, FileId, FileNameRes, GlobalDefId, ImplTargetKey, ModuleTree, OverlaySourceDb};
use ridx_syntax::ty_infer::{BodyInferCtx, LocalCstDefs};

use crate::overlay::OverlayManager;

use super::changed_texts::{ChangedText, CrateNow};
use super::left_out::{Aside, Together};
use super::meta::CorpusSourceDb;
use super::new_files::{NewFile, Open, MAX_DEPTH};
pub(crate) use super::parsed::CachedParsed;
use super::query_infer::{CachedFnInfer, FnKey};
use super::query_loc::lookup_live_text;
use super::v5_db::{LiveState, RidxV5ItemDb};
use super::v5_lazy::PoolStr;

/// The map of a unit with the items that its files have in a text that is not indexed.
pub(super) struct CachedDirtyCrate {
    /// What [`LiveEngine::maps`] was when it was made: another number for another map.
    pub(super) number: u64,
    pub(super) new_mod_tree: Option<ModuleTree>,
    pub(super) def_map: CrateDefMap,
    /// The files on disk that the index does not have and that its modules are in.
    pub(super) reached: Vec<FileId>,
    /// The file that is a module of it alone: one that is left out, and that it was made for a question about.
    pub(super) left_out: Option<FileId>,
}

/// Files that are modules of a crate also when no `mod` leads to them.
#[derive(Clone)]
pub(super) struct Strays {
    all: Vec<FileId>,
    /// The one that is asked about, and those of the modules around it.
    pub(super) asked: Vec<FileId>,
}

pub(crate) struct LiveEngine {
    pub src: CorpusSourceDb,
    pub state: LiveState,
    pub(super) loaded_dirs: HashSet<PathBuf>,
    pub(super) src_loaded: Vec<bool>,
    /// The units whose files were compared with what is on disk.
    pub(super) is_compared: Vec<bool>,
    activated_roots: Vec<bool>,
    path_cache: HashMap<PathBuf, (usize, FileId, PathBuf)>,
    /// The unit of each file that was asked about, and whether one that does not have the file was looked for.
    file_to_unit: HashMap<PathBuf, (Option<usize>, bool)>,
    /// The files that were asked about in a unit that does not compile them.
    outside: HashSet<(usize, FileId)>,
    /// The files that the index does not have yet, and those of them that are left out.
    pub(super) new_files: HashSet<FileId>,
    pub(super) left_out: HashSet<FileId>,
    pub(super) together: Together,
    pub(super) snapshots: HashMap<usize, CrateSnapshot>,
    pub(crate) shared_ext_cache: ExtScopeCache,
    pub(super) dirty_crates: HashMap<usize, CachedDirtyCrate>,
    pub(super) aside: HashMap<usize, Aside>,
    /// Goes up with each map of new items that is made, and each time the places in one move.
    pub(super) maps: u64,
    pub(super) pending_method_shards: Vec<usize>,
    pub inherent_names_by_head: HashMap<ImplTargetKey, Vec<PoolStr>>,
    pub trait_method_names: HashMap<GlobalDefId, Vec<PoolStr>>,
    pub(crate) hidden: super::query_hidden::HiddenCache,
    /// The text that is asked about.
    pub parsed: Option<Arc<CachedParsed>>,
    /// The files as they were indexed.
    pub(super) indexed: HashMap<FileId, Arc<CachedParsed>>,
    /// The last text of each file that is open.
    pub(super) changed: HashMap<FileId, Arc<CachedParsed>>,
    pub fn_cache: HashMap<FnKey, CachedFnInfer>,
    /// The keys of `fn_cache`, the oldest first.
    pub(super) fn_fifo: VecDeque<FnKey>,
    /// The names in the whole of the last file that was asked about in a function with new items around it.
    pub(super) file_names: Option<(FnKey, Arc<FileNameRes>)>,
    pub infer_ctx: BodyInferCtx,
    pub shared_macro_defs: LocalCstDefs,
    /// The number of the map that `shared_macro_defs` was filled with.
    pub(super) macro_defs_items: u64,
    pub shared_file_res: FileNameRes,
}

impl LiveEngine {
    pub fn new(ws: &WorkspaceIndex) -> Self {
        let n = ws.crate_count();
        let (src, state) = LiveState::new_lazy(ws);
        Self {
            src,
            state,
            loaded_dirs: HashSet::new(),
            src_loaded: vec![false; n],
            is_compared: vec![false; n],
            activated_roots: vec![false; n],
            path_cache: HashMap::new(),
            file_to_unit: HashMap::new(),
            outside: HashSet::new(),
            new_files: HashSet::new(),
            left_out: HashSet::new(),
            together: Together::default(),
            snapshots: HashMap::new(),
            shared_ext_cache: ExtScopeCache::new(),
            dirty_crates: HashMap::new(),
            aside: HashMap::new(),
            maps: 0,
            pending_method_shards: Vec::new(),
            inherent_names_by_head: HashMap::new(),
            trait_method_names: HashMap::new(),
            hidden: Default::default(),
            parsed: None,
            indexed: HashMap::new(),
            changed: HashMap::new(),
            fn_cache: HashMap::with_capacity(64),
            fn_fifo: VecDeque::with_capacity(64),
            file_names: None,
            infer_ctx: BodyInferCtx::new(),
            shared_macro_defs: LocalCstDefs::new(),
            macro_defs_items: 0,
            shared_file_res: FileNameRes::new(),
        }
    }

    #[inline]
    pub fn locate_and_parse_file(&mut self, ws: &WorkspaceIndex, p: &Path, m: &HashMap<PathBuf, String>, o: Option<&OverlayManager>) -> Option<(usize, FileId, PathBuf)> {
        let (r_idx, fid, canon) = self.resolve_file_entry_with(ws, p, m, o, None, true)?;
        self.parse_resolved_file(ws, r_idx, fid, &canon, m, o, None);
        Some((r_idx, fid, canon))
    }

    pub fn resolve_file_entry(
        &mut self,
        ws: &WorkspaceIndex,
        raw_path: &Path,
        manual: &HashMap<PathBuf, String>,
        overlays: Option<&OverlayManager>,
        clean_hint: Option<&str>,
    ) -> Option<(usize, FileId, PathBuf)> {
        self.resolve_file_entry_with(ws, raw_path, manual, overlays, clean_hint, false)
    }

    fn resolve_file_entry_with(
        &mut self,
        ws: &WorkspaceIndex,
        raw_path: &Path,
        manual: &HashMap<PathBuf, String>,
        overlays: Option<&OverlayManager>,
        clean_hint: Option<&str>,
        allow_ancestor_clean: bool,
    ) -> Option<(usize, FileId, PathBuf)> {
        if let Some(hit) = self.path_cache.get(raw_path).cloned() {
            self.src.refresh(hit.1);
            return Some(hit);
        }
        let no_overlays = manual.is_empty() && overlays.is_none_or(|o| o.open_count() == 0);
        let abs = if raw_path.is_absolute() { raw_path.to_path_buf() } else { self.src.ws_root.join(raw_path) };
        let canon =
            if self.src.canon_root == self.src.ws_root && self.state.units_by_file.contains_key(&abs) { abs.clone() } else { abs.canonicalize().unwrap_or_else(|_| abs.clone()) };
        // Which unit a new file belongs to can change with each text.
        let place = canonicalize_cached(&abs);
        if let Some(NewFile { unit, is_left_out, .. }) = self.place_of_new_file(ws, &place, (manual, overlays)) {
            let fid = self.ensure_file_id(ws, &place, &place, manual, overlays, clean_hint)?;
            _ = if is_left_out { self.left_out.insert(fid) } else { self.left_out.remove(&fid) };
            self.src.refresh(fid);
            self.mark_new(fid);
            return Some((unit, fid, place));
        }
        // One that left itself out, by a line that is gone.
        if let Some(fid) = self.src.by_abs.get(&place).copied().filter(|fid| self.left_out.remove(fid)) {
            self.forget_new_file(fid);
        }
        let allow_unindexed = allow_ancestor_clean || (!no_overlays && lookup_live_text(&abs, &canon, manual, overlays).is_some());
        let r_idx = if let Some(&(known, _)) = self.file_to_unit.get(&canon).filter(|(unit, was_allowed)| unit.is_some() || *was_allowed || !allow_unindexed) {
            known?
        } else {
            let found = super::query_unit::find_best_unit(ws, &mut self.state, &abs, &canon, allow_unindexed);
            self.file_to_unit.insert(canon.clone(), (found, allow_unindexed));
            found?
        };
        let fid = self.ensure_file_id(ws, &abs, &canon, manual, overlays, clean_hint)?;
        // What a file is that the index has nothing in hangs on its text.
        if self.state.metas[r_idx].is_dependency || !canon.starts_with(&self.src.canon_root) || self.unit_without_items(ws, &canon).is_none() {
            self.path_cache.insert(raw_path.to_path_buf(), (r_idx, fid, canon.clone()));
        }
        Some((r_idx, fid, canon))
    }

    pub fn locate_and_parse_file_with_hint(
        &mut self,
        ws: &WorkspaceIndex,
        raw_path: &Path,
        manual: &HashMap<PathBuf, String>,
        overlays: Option<&OverlayManager>,
        clean_hint: Option<&str>,
        target_offset: Option<u32>,
    ) -> Option<(usize, FileId, PathBuf)> {
        let (r_idx, fid, canon) = self.resolve_file_entry(ws, raw_path, manual, overlays, clean_hint)?;
        self.parse_resolved_file(ws, r_idx, fid, &canon, manual, overlays, target_offset);
        Some((r_idx, fid, canon))
    }

    /// Makes the file `fid` the one asked about: its open text, or the one on disk, which the index may not have yet.
    #[allow(clippy::too_many_arguments)]
    pub fn parse_resolved_file(
        &mut self,
        ws: &WorkspaceIndex,
        r_idx: usize,
        fid: FileId,
        canon: &Path,
        manual: &HashMap<PathBuf, String>,
        overlays: Option<&OverlayManager>,
        target_offset: Option<u32>,
    ) {
        let no_overlays = manual.is_empty() && overlays.is_none_or(|o| o.open_count() == 0);
        let open = (!no_overlays).then(|| lookup_live_text(canon, canon, manual, overlays)).flatten();
        let newer = self.src.files[fid.0 as usize].newer.as_ref().map(|newer| Arc::clone(&newer.text));
        let new = self.new_files.contains(&fid).then(|| Arc::clone(&self.src.files[fid.0 as usize].text));
        self.parsed = Some(match open.as_ref().or(newer.as_deref()).or(new.as_deref()) {
            Some(text) => self.changed(fid, text),
            None => {
                // The index has the signatures of the other functions of the file.
                let is_enough = ws.readers().get(r_idx).is_some_and(|r| !r.fn_sigs().is_empty());
                self.indexed(fid, target_offset.filter(|_| is_enough))
            }
        });
    }

    pub fn ensure_unit_shards(&mut self, ws: &WorkspaceIndex, r_idx: usize) {
        if !self.activated_roots[r_idx] {
            self.activated_roots[r_idx] = true;
            let newly = RidxV5ItemDb::view_mut(ws, &mut self.src, &mut self.state).activate_reachable_shards(r_idx, &mut self.loaded_dirs, &mut self.src_loaded);
            self.pending_method_shards.extend_from_slice(&newly);
        }
    }

    pub fn activate_unit_and_def_map(
        &mut self,
        ws: &WorkspaceIndex,
        r_idx: usize,
        fid: FileId,
        canon: &Path,
        manual: &HashMap<PathBuf, String>,
        overlays: Option<&OverlayManager>,
    ) -> Option<u64> {
        self.activate_unit_and_def_map_at(ws, r_idx, fid, canon, manual, overlays, None)
    }

    /// Gets the unit `r_idx` ready for questions about the file `fid`, or about its byte `byte_offset` alone. Returns the
    /// number of the map with its new items, 0 when it has none.
    #[allow(clippy::too_many_arguments)]
    pub fn activate_unit_and_def_map_at(
        &mut self,
        ws: &WorkspaceIndex,
        r_idx: usize,
        fid: FileId,
        canon: &Path,
        manual: &HashMap<PathBuf, String>,
        overlays: Option<&OverlayManager>,
        byte_offset: Option<u32>,
    ) -> Option<u64> {
        self.ensure_unit_shards(ws, r_idx);
        self.read_asked(ws);
        self.ensure_snapshot(ws, r_idx, fid);
        // The names of its root can come from a crate that another one hands on.
        while self.read_asked(ws) {
            self.renew_snapshot(ws, r_idx, fid);
        }
        let mut changed = self.together.known(r_idx).unwrap_or_else(|| self.files_with_other_items(ws, r_idx, manual, overlays));
        self.together.keep(r_idx, &changed);
        // One that is asked about without being open, or one with tests that the index does not have.
        let has_unread_tests = |text: &CachedParsed| self.state.metas[r_idx].lacks_tests && text.src.contains("test");
        // A new file that a line leads to is in the map already, when that was made for another one.
        let is_reached = |file: FileId| !self.left_out.contains(&file) && self.dirty_crates.get(&r_idx).is_some_and(|krate| krate.reached.contains(&file));
        let is_new = |text: &CachedParsed| self.new_files.contains(&text.file) && !text.has_indexed_items && !is_reached(text.file);
        let asked = self.parsed.as_ref().filter(|text| is_new(text) || has_unread_tests(text));
        let mut asked_files = Vec::new();
        for text in self.asked_texts(ws, r_idx, (asked.cloned(), canon), (manual, overlays)) {
            asked_files.push(text.file);
            if let Err(at) = changed.binary_search_by_key(&text.file, |known| known.file) {
                changed.insert(at, text);
            }
        }
        let strays = Strays { all: changed.iter().map(|text| text.file).filter(|file| self.new_files.contains(file)).collect(), asked: asked_files };
        self.set_others_aside(r_idx);
        self.change_maps(r_idx, &changed);
        if changed.is_empty() {
            if self.dirty_crates.remove(&r_idx).is_some() {
                self.state.changed_texts.retain(|(krate, _), _| krate.0 as usize != r_idx);
            }
            self.bind_clean_file_if_indexed(ws, r_idx, fid, canon, byte_offset);
            return Some(0);
        }
        self.add_reached(r_idx, &mut changed, (manual, overlays));
        if !self.keeps_map(r_idx, &changed) {
            self.make_map(ws, (r_idx, fid), changed.clone(), strays.clone(), (manual, overlays))?;
            while self.read_asked(ws) {
                self.renew_snapshot(ws, r_idx, fid);
                self.make_map(ws, (r_idx, fid), changed.clone(), strays.clone(), (manual, overlays))?;
            }
        }
        self.dirty_crates.get(&r_idx).map(|krate| krate.number)
    }

    /// Makes the map of unit `r_idx` with the items of `changed`, and of the new files that they lead to.
    fn make_map(&mut self, ws: &WorkspaceIndex, (r_idx, fid): (usize, FileId), mut changed: Vec<Arc<CachedParsed>>, strays: Strays, open: Open<'_>) -> Option<()> {
        if self.snapshots.get(&r_idx).is_some_and(CrateSnapshot::is_indexed_only) {
            RidxV5ItemDb::view_mut(ws, &mut self.src, &mut self.state).load_crate_sources(r_idx, &mut self.loaded_dirs, &mut self.src_loaded);
            let root_fid = self.resolve_root_fid(r_idx, fid);
            let db = RidxV5ItemDb::view(ws, &self.src, &self.state);
            self.snapshots.insert(r_idx, CrateSnapshot::build_clean(&db, &self.src, CrateId(r_idx as u32), root_fid));
        }
        self.find_new_files(ws, r_idx);
        self.add_named_in_std(r_idx, &mut changed, &strays);
        let mut krate = self.map_with(ws, r_idx, &changed, &strays)?;
        for _ in 0..MAX_DEPTH {
            let Some(found) = krate.new_mod_tree.as_ref().map(|tree| self.find_reached(ws, tree, &changed, open)).filter(|found| !found.is_empty()) else { break };
            changed.extend(found);
            changed.sort_by_key(|text| text.file);
            krate = self.map_with(ws, r_idx, &changed, &strays)?;
        }
        self.dirty_crates.insert(r_idx, krate);
        Some(())
    }

    fn map_with(&mut self, ws: &WorkspaceIndex, r_idx: usize, changed: &[Arc<CachedParsed>], strays: &Strays) -> Option<CachedDirtyCrate> {
        self.state.changed_texts.retain(|(krate, _), _| krate.0 as usize != r_idx);
        let mut texts = OverlaySourceDb::new(&self.src, self.src.files.len() as u32);
        for text in changed {
            texts.set_file_override(text.file, text.src.to_string());
            self.state.changed_texts.insert((CrateId(r_idx as u32), text.file), ChangedText::new(Arc::clone(text)));
        }
        let files: Vec<FileId> = changed.iter().map(|text| text.file).collect();
        texts.set_strays(strays.all.clone(), strays.asked.clone());
        self.state.names_itself = self.has_target(r_idx, &strays.all).then_some(r_idx);
        let tree_of = |file| changed.iter().find(|text| text.file == file).map(|text| text.tree());
        let db = RidxV5ItemDb::view(ws, &self.src, &self.state);
        let snap = self.snapshots.get_mut(&r_idx)?;
        snap.ensure_dirty_base(&db, &self.src);
        let (new_mod_tree, def_map) = snap.with_dirty_files(&db, &texts, &files, tree_of);
        self.maps += 1;
        let tree = new_mod_tree.as_ref().unwrap_or(&snap.mod_tree);
        let is_reached = |file: &FileId| !strays.all.contains(file) && self.new_files.contains(file) && tree.modules_for_file(*file).next().is_some();
        let reached = files.into_iter().filter(is_reached).collect();
        Some(CachedDirtyCrate { number: self.maps, new_mod_tree, def_map, reached, left_out: self.asked_left_out() })
    }

    /// Gives the modules of the file `fid` their scopes when the snapshot of unit `r_idx` is made from the index alone.
    fn bind_clean_file_if_indexed(&mut self, ws: &WorkspaceIndex, r_idx: usize, fid: FileId, canon: &Path, byte_offset: Option<u32>) {
        let Some(parsed) = self.parsed.clone() else { return };
        let st = parsed.tree();
        let db = RidxV5ItemDb::view(ws, &self.src, &self.state);
        let Some(snap) = self.snapshots.get(&r_idx).filter(|snap| snap.is_indexed_only() && snap.is_unbound_at(&db, fid, st, byte_offset)) else { return };
        let is_new = snap.mod_tree.modules_for_file(fid).next().is_none();
        if is_new && self.outside.contains(&(r_idx, fid)) {
            return;
        }
        let mod_path = if is_new { super::query_unit::register_single_file_spans(ws, &self.src, &mut self.state, r_idx, fid, canon) } else { Some(String::new()) };
        let snap = self.snapshots.get_mut(&r_idx);
        // A file that is not compiled in the unit has no module there: not the root, which is that of another file.
        let Some((snap, mod_path)) = snap.zip(mod_path).filter(|(snap, path)| snap.mod_tree.find_by_path(path).is_some()) else {
            self.outside.insert((r_idx, fid));
            return;
        };
        snap.put_ext_cache(std::mem::take(&mut self.shared_ext_cache));
        let db = RidxV5ItemDb::view(ws, &self.src, &self.state);
        snap.bind_indexed_file_at(&db, fid, st, &mod_path, byte_offset);
        self.shared_ext_cache = snap.take_ext_cache();
    }

    pub fn active_def_map(&self, r_idx: usize) -> Option<CrateNow<'_>> {
        crate_now(&self.snapshots, &self.dirty_crates, r_idx)
    }
}

/// The unit `r_idx` as it is now, for one who changes something else of the engine meanwhile.
pub(super) fn crate_now<'a>(snapshots: &'a HashMap<usize, CrateSnapshot>, changed: &'a HashMap<usize, CachedDirtyCrate>, r_idx: usize) -> Option<CrateNow<'a>> {
    let snapshot = snapshots.get(&r_idx)?;
    let indexed = (snapshot, None, &snapshot.clean_def_map);
    Some(changed.get(&r_idx).map_or(indexed, |krate| (snapshot, krate.new_mod_tree.as_ref(), &krate.def_map)))
}
