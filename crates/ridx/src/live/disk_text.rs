/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a file is on disk now, next to the text that the index was made from. The places in the index are places in that text. The
//! two differ while a saved text cannot be compiled, and when the file changed while no server ran.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use ridx_format::{canonicalize_cached, is_source_of, join_resolving_overlap, WorkspaceIndex};
use ridx_syntax::name_res::FileId;

use super::meta::{CorpusFile, CorpusSourceDb, LineIndex};
use super::parsed::CachedParsed;
use super::query::LiveDb;
use super::query_state::LiveEngine;
use super::v5_db::LiveState;

/// The time and the length of a file on disk.
pub(super) type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// The text of a file on disk that is not the one the index was made from.
pub(super) struct Newer {
    pub text: Arc<String>,
    lines: LineIndex,
    /// Whether it has the items of that one, once it was parsed.
    has_indexed_items: Option<bool>,
}

impl CorpusFile {
    /// The text on disk.
    pub fn on_disk(&self) -> (&str, &LineIndex) {
        self.newer.as_deref().map_or((&self.text, &self.lines), |newer| (&newer.text, &newer.lines))
    }

    fn set_on_disk(&mut self, text: String) {
        self.newer = (text != *self.text).then(|| Box::new(Newer { lines: LineIndex::new(&text), text: Arc::new(text), has_indexed_items: None }));
    }
}

impl CorpusSourceDb {
    pub(super) fn path_of(&self, file: FileId) -> PathBuf {
        self.ws_root.join(&self.files[file.0 as usize].rel_path)
    }

    /// `file`, a path without links, as the index spells it: by the path of the workspace that it was made with. On Windows that one
    /// does not start with `\\?\`.
    pub(super) fn as_listed<'p>(&self, file: &'p Path) -> Cow<'p, Path> {
        let inside = file.strip_prefix(&self.canon_root).ok().filter(|_| self.canon_root != self.ws_root);
        inside.map_or(Cow::Borrowed(file), |inside| Cow::Owned(self.ws_root.join(inside)))
    }

    /// Takes in the file `abs`, `canon` without links, that has the text `on_disk`. With `recorded`, the hash of the text that the
    /// index was made from, it gets that text where ridx kept it.
    pub(super) fn add_file(&mut self, ws: &WorkspaceIndex, abs: &Path, canon: &Path, on_disk: String, recorded: Option<u64>) -> FileId {
        let changed = recorded.filter(|&hash| !is_source_of(hash, on_disk.as_bytes()));
        // Without the text that was indexed, all of it is new.
        let indexed = changed.map(|hash| ws.source_snapshot(Some(canon), hash).unwrap_or_default());
        let id = match indexed {
            Some(indexed) => {
                let id = self.upsert_canonical_file(abs, canon, indexed);
                self.files[id.0 as usize].set_on_disk(on_disk);
                id
            }
            None => self.upsert_canonical_file(abs, canon, on_disk),
        };
        self.files[id.0 as usize].stamp = stamp(canon);
        id
    }

    /// Reads `file` again when it changed on disk.
    pub(super) fn refresh(&mut self, file: FileId) {
        let path = self.path_of(file);
        let known = &mut self.files[file.0 as usize];
        let now = stamp(&path);
        if now.is_none() || now == known.stamp {
            return;
        }
        if let Ok(text) = fs::read_to_string(&path) {
            known.stamp = now;
            known.set_on_disk(text);
        }
    }
}

impl LiveState {
    /// The units that compile `file`, a path without links, each with the number of the file in it.
    pub(super) fn units_of(&self, src: &CorpusSourceDb, file: &Path) -> Option<&Vec<(usize, u32)>> {
        self.units_by_file.get(file).or_else(|| self.units_by_file.get(&*src.as_listed(file)))
    }
}

impl LiveEngine {
    /// Reads the files beside those of unit `r_idx`: a module that is in no index yet has one.
    pub(super) fn find_new_files(&mut self, ws: &WorkspaceIndex, r_idx: usize) {
        let dir = self.state.metas[r_idx].root_rs_abs.as_deref().and_then(Path::parent);
        if let Some(dir) = dir.filter(|dir| !dir.join("Cargo.toml").is_file()).map(Path::to_path_buf) {
            self.src.load_dir_once(ws, &dir, &mut self.loaded_dirs);
        }
    }

    /// Finds the files of unit `r_idx` that have another text on disk than the index was made from.
    pub(super) fn find_changed_files(&mut self, ws: &WorkspaceIndex, r_idx: usize) {
        if std::mem::replace(&mut self.is_compared[r_idx], true) || self.state.metas[r_idx].is_dependency {
            return;
        }
        let (reader, root) = (&ws.readers()[r_idx], self.state.metas[r_idx].source_root.clone().unwrap_or_else(|| self.src.ws_root.clone()));
        for file in 0..reader.header().files_count {
            let (name, hash) = (reader.get_file(file), reader.file_source_hash(file));
            let path = join_resolving_overlap(&root, Path::new(name));
            if name.is_empty() || hash == 0 || self.src.by_abs.contains_key(&path) {
                continue;
            }
            let Some(on_disk) = fs::read(&path).ok().filter(|text| !is_source_of(hash, text)).and_then(|text| String::from_utf8(text).ok()) else { continue };
            let canon = path.canonicalize().unwrap_or_else(|_| path.clone());
            self.src.add_file(ws, &path, &canon, on_disk, Some(hash));
        }
    }

    /// The files under `root` that have other items on disk than in the index, of unit `r_idx` or of none. Not those in `open`.
    pub(super) fn files_changed_on_disk(&mut self, r_idx: usize, root: &Path, open: &HashSet<PathBuf>) -> Vec<Arc<CachedParsed>> {
        let files = self.src.files.iter().enumerate().filter_map(|(id, file)| Some((FileId(id as u32), file.newer.as_deref()?)));
        let files = files.filter(|(file, _)| !self.new_files.contains(file));
        let files: Vec<(FileId, Arc<String>)> = files.filter(|(_, newer)| newer.has_indexed_items != Some(true)).map(|(id, newer)| (id, Arc::clone(&newer.text))).collect();
        let mut changed = Vec::new();
        for (file, text) in files {
            let path = self.src.path_of(file);
            let canon = canonicalize_cached(&path);
            let units = self.state.units_by_file.get(&path).or_else(|| self.state.units_by_file.get(&canon));
            if !canon.starts_with(root) || open.contains(&canon) || units.is_some_and(|units| units.iter().all(|&(unit, _)| unit != r_idx)) {
                continue;
            }
            let parsed = self.changed(file, &text);
            if let Some(newer) = &mut self.src.files[file.0 as usize].newer {
                newer.has_indexed_items = Some(parsed.has_indexed_items);
            }
            changed.extend(Some(parsed).filter(|text| !text.has_indexed_items));
        }
        changed
    }
}

impl LiveDb {
    /// The file `path` changed on disk, or an editor that had it open closed it.
    pub fn file_changed(&mut self, path: &Path) {
        let Some(engine) = self.engine.as_mut() else { return };
        let canon = canonicalize_cached(path);
        let known = engine.src.by_abs.get(path).or_else(|| engine.src.by_abs.get(&*canon)).copied();
        let units = engine.state.units_by_file.get(path).or_else(|| engine.state.units_by_file.get(&*canon));
        match (known, units) {
            (None, Some(units)) => units.iter().for_each(|&(unit, _)| engine.is_compared[unit] = false),
            // A new file: it may be the one of a module that a text declares already.
            (_, None) if path.extension().is_some_and(|extension| extension == "rs") => {
                engine.loaded_dirs.retain(|dir| !canon.starts_with(dir));
                let is_around = |root: &Path| canon.starts_with(canonicalize_cached(root));
                engine.aside.clear();
                engine.dirty_crates.retain(|&unit, _| !engine.state.metas[unit].source_root.as_deref().is_some_and(is_around));
            }
            _ => {}
        }
        if let Some(file) = known {
            engine.src.refresh(file);
            if engine.new_files.contains(&file) && !canon.is_file() {
                engine.forget_new_file(file);
            }
        }
    }
}
