/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The files that an index is older than. A crate that does not compile keeps the index of the last text that did, and so
//! do the crates that need it: the run that read their files ends well, and the answers about them are of the text before.
//! `ridx/status` names these files (issue #119) and the targets that keep such an index.

use super::*;
use ridx_format::{is_source_of, join_resolving_overlap, WorkspaceIndex};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// What an index is older than.
#[derive(Clone)]
pub struct Outdated {
    /// The files with another text on disk, sorted.
    pub files: Vec<PathBuf>,
    /// The targets that were compiled from an older text of one of them, as `ridx/status` has them.
    pub targets: Vec<Value>,
}

impl Reindexer {
    /// For `ridx/status`: the files of `root` with another text on disk than its loaded index was made from, as the
    /// last run that ended found them. `None` while no run has compared them.
    pub fn outdated_of(&self, root: &Path) -> Option<Outdated> {
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).get(root)?.outdated.clone()
    }

    /// Another process has made the index of `root` that is loaded now. What was found for the one before holds no more, and a file saved
    /// again with the text that the last run here has read is a change.
    pub(crate) fn compare_again(&self, root: &Path) {
        let root = ridx_format::canonicalize_best_effort(root);
        let registration = match self.roots.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&root) {
            Some(st) => {
                st.outdated = None;
                st.seen.clear();
                st.registration
            }
            None => return,
        };
        let roots = Arc::clone(&self.roots);
        std::thread::spawn(move || Self::compare(&roots, &root, registration));
    }

    /// Compares the files of `root` with the index on disk, when that is not known.
    pub(super) fn compare(roots: &Mutex<HashMap<PathBuf, RootState>>, root: &Path, registration: u64) {
        let is_unknown = |st: &RootState| st.registration == registration && st.outdated.is_none();
        if !roots.lock().unwrap_or_else(|e| e.into_inner()).get(root).is_some_and(is_unknown) {
            return;
        }
        let Ok(ws) = WorkspaceIndex::open(root) else { return };
        let outdated = outdated_files(&ws, root);
        if let Some(st) = roots.lock().unwrap_or_else(|e| e.into_inner()).get_mut(root).filter(|st| is_unknown(st)) {
            st.outdated = Some(outdated);
        }
    }
}

/// The files under `root` that a unit of `ws` was compiled from with another text than they have now, and the targets of these units.
pub(super) fn outdated_files(ws: &WorkspaceIndex, root: &Path) -> Outdated {
    // The units by the hash that they have of a file.
    let mut recorded: BTreeMap<PathBuf, BTreeMap<u64, Vec<usize>>> = BTreeMap::new();
    for (unit, reader) in ws.readers().iter().enumerate().filter(|(unit, _)| !ws.is_reader_external(*unit)) {
        let base = ws.source_root_at(unit).unwrap_or(root);
        for file in 0..reader.files_count() {
            let (name, hash) = (reader.get_file(file), reader.file_source_hash(file));
            if name.is_empty() || hash == 0 {
                continue;
            }
            let Some(path) = source_of(root, join_resolving_overlap(base, Path::new(name))) else { continue };
            recorded.entry(path).or_default().entry(hash).or_default().push(unit);
        }
    }
    let (mut files, mut units) = (Vec::new(), BTreeSet::new());
    for (path, hashes) in recorded {
        let text = std::fs::read(&path).ok();
        let older: Vec<usize> = hashes.into_iter().filter(|&(hash, _)| !text.as_ref().is_some_and(|text| is_source_of(hash, text))).flat_map(|(_, units)| units).collect();
        if !older.is_empty() {
            files.push(path);
            units.extend(older);
        }
    }
    Outdated { files, targets: ws.targets_with(|unit| units.contains(&unit)) }
}

/// `path` without links when it is a source under `root`, and not what a build script wrote.
fn source_of(root: &Path, path: PathBuf) -> Option<PathBuf> {
    // On Windows a path without links has another beginning.
    let path = if path.starts_with(root) { path } else { ridx_format::canonicalize_best_effort(&path) };
    path.strip_prefix(root).is_ok_and(|rest| !rest.starts_with("target")).then_some(path)
}
