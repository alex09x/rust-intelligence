/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which crates have code that is newer than their index, or none yet, by the texts of now.

use super::closed::{id_of, root_of, IndexId, FRESH};
use crate::overlay::OverlayManager;
use ridx_format::{canonicalize_cached, CrateByText, Lacks, WorkspaceIndex};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// What was found for a workspace, and when.
struct Seen {
    of: IndexId,
    at: Instant,
    manifests: Vec<(PathBuf, Option<SystemTime>)>,
    crates: Vec<CrateByText>,
}

/// The crates of the workspaces, kept for as long as the index and the manifests are the same.
#[derive(Default)]
pub(super) struct Behind(HashMap<PathBuf, Seen>);

impl Behind {
    /// Those of `ws`. One that has new names alone is among them while a document of it has another text than the one that was indexed.
    pub fn of(&mut self, ws: &WorkspaceIndex, ov: &OverlayManager) -> Vec<CrateByText> {
        if ws.not_indexed().is_none() {
            return Vec::new();
        }
        let (root, id) = (root_of(ws), id_of(ws));
        if !self.0.get(root).is_some_and(|seen| seen.of == id && seen.at.elapsed() < FRESH) {
            let manifests = ws.manifests();
            match self.0.get_mut(root).filter(|seen| seen.of == id && seen.manifests == manifests) {
                Some(seen) => seen.at = Instant::now(),
                None => _ = self.0.insert(root.to_path_buf(), Seen { of: id, at: Instant::now(), manifests, crates: ws.crates_behind() }),
            }
        }
        let crates = self.0.get(root).map_or(&[][..], |seen| &seen.crates);
        if crates.is_empty() {
            return Vec::new();
        }
        let files = ov.open_file_paths().into_iter().filter(|file| ov.get(file).is_some_and(|open| open.is_dirty()));
        let edited: Vec<PathBuf> = files.map(|file| canonicalize_cached(Path::new(&file))).collect();
        let is_older = |of: &&CrateByText| of.lacks == Lacks::All || edited.iter().any(|file| file.starts_with(&of.package));
        crates.iter().filter(is_older).cloned().collect()
    }

    pub fn look_again(&mut self) {
        self.0.clear();
    }
}
