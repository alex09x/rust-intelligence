/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An absolute path in the coordinates a reader stores its files in, and whether a workspace crate compiles a file
//! from outside its package.

use super::{fast_path_starts_with, is_clean_posix_bytes};
use crate::paths::canonicalize_cached;
use crate::workspace::WorkspaceIndex;
use std::path::{Component, Path};

impl WorkspaceIndex {
    /// `p` (absolute) as the reader at `reader_idx` may store it, to try in order: relative to the workspace root, then
    /// relative to the reader's source root. A file under the reader's source root (under the workspace root, for a
    /// reader that records none) is tried in both forms. A workspace crate stores every file relative to the workspace
    /// root, also one outside its package that it includes by `#[path]` or `include!`
    /// (`crates/core/src/../../../src/api/client.rs`), so for it a file anywhere under the workspace root is tried in that
    /// form as well: a crate that takes all of the root package's `src/` that way had no go to definition in those files.
    /// A dependency stores its paths relative to its own package, where that form would name another file.
    pub(crate) fn stored_forms_of_absolute<'p>(&self, reader_idx: usize, p: &'p Path, p_clean: bool) -> [Option<&'p str>; 2] {
        let root_opt = self.reader_root(reader_idx);
        let ws_opt = self.workspace_root.as_deref();
        let in_root = match (root_opt, ws_opt) {
            (Some(root), _) if root.is_absolute() => fast_path_starts_with(p, p_clean, root),
            (Some(root), Some(ws)) => p.starts_with(ws.join(root)),
            (Some(_), None) => false,
            (None, Some(ws)) => fast_path_starts_with(p, p_clean, ws),
            (None, None) => true,
        };
        let ws_rel = ws_opt.filter(|_| in_root || !self.is_reader_dependency(reader_idx)).and_then(|ws| p.strip_prefix(ws).ok()).and_then(|r| r.to_str());
        let root_rel = root_opt.filter(|_| in_root).and_then(|root| p.strip_prefix(root).ok()).and_then(|r| r.to_str());
        [ws_rel, root_rel]
    }

    /// Whether the reader at `reader_idx` has the file at `p` in its file table, looked up by spelling alone: a file no
    /// crate compiles (a new one) is asked for on every request, and the search for a crate including it must not
    /// resolve paths of every package on the file system (review of PR #22). A stored spelling with `..` (a `#[path]`
    /// from outside the package) is taken only when the file system resolves it to `p` too, since through a symlinked
    /// directory `..` leads elsewhere than its lexical reading (review of PR #22).
    pub(crate) fn includes_file(&self, reader_idx: usize, p: &Path) -> bool {
        let (Some(reader), Some(file)) = (self.readers.get(reader_idx), p.to_str()) else { return false };
        let p_clean = is_clean_posix_bytes(p.as_os_str().as_encoded_bytes());
        let in_table = |s: &str| self.reader_find_file_id(reader_idx, s);
        let fid = in_table(file).or_else(|| if p.is_absolute() { self.stored_forms_of_absolute(reader_idx, p, p_clean).into_iter().flatten().find_map(in_table) } else { None });
        let Some(fid) = fid else { return false };
        let stored = Path::new(reader.get_file(fid));
        if !stored.components().any(|c| c == Component::ParentDir) {
            return true;
        }
        let stored_abs = match self.workspace_root.as_deref() {
            Some(ws) if stored.is_relative() => ws.join(stored),
            _ => stored.to_path_buf(),
        };
        canonicalize_cached(&stored_abs) == canonicalize_cached(p)
    }
}
