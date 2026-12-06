/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An absolute path in the coordinates a reader stores its files in, looked up by spelling.

use super::fast_path_starts_with;
use crate::paths::canonicalize_cached;
use crate::workspace::WorkspaceIndex;
use std::path::{Component, Path};

impl WorkspaceIndex {
    /// `p` (absolute) as the reader at `reader_idx` may store it, to try in order: relative to the workspace root, then
    /// relative to the reader's source root, each with the root it is relative to. A file under the reader's source root
    /// (under the workspace root, for a reader that records none) is tried in both forms. A workspace crate stores every
    /// file relative to the workspace root, also one outside its package that it includes by `#[path]` or `include!`
    /// (`crates/core/src/../../../src/api/client.rs`), so for it a file anywhere under the workspace root is tried in that
    /// form as well: a crate that takes all of the root package's `src/` that way had no go to definition in those files.
    /// A dependency stores its paths relative to its own package, where that form would name another file.
    fn stored_forms_of_absolute<'p, 's>(&'s self, reader_idx: usize, p: &'p Path, p_clean: bool) -> [Option<(&'p str, &'s Path)>; 2] {
        let root_opt = self.reader_root(reader_idx);
        let ws_opt = self.workspace_root.as_deref();
        let in_root = match (root_opt, ws_opt) {
            (Some(root), _) if root.is_absolute() => fast_path_starts_with(p, p_clean, root),
            (Some(root), Some(ws)) => p.starts_with(ws.join(root)),
            (Some(_), None) => false,
            (None, Some(ws)) => fast_path_starts_with(p, p_clean, ws),
            (None, None) => true,
        };
        let relative_to = |base: &'s Path| p.strip_prefix(base).ok().and_then(|r| r.to_str()).map(|s| (s, base));
        let ws_rel = ws_opt.filter(|_| in_root || !self.is_reader_dependency(reader_idx)).and_then(relative_to);
        let root_rel = root_opt.filter(|_| in_root).and_then(relative_to);
        [ws_rel, root_rel]
    }

    /// The file id of the absolute `p` in the file table of the reader at `reader_idx`, and the spelling that found it:
    /// `p` as stored, else one of its stored forms, compared without the file system. A stored spelling with `..` (a
    /// `#[path]` from outside the package) is taken only when the file system resolves it to the same file as `p`:
    /// through a symlinked directory `..` leads elsewhere than its lexical reading (reviews of PR #22). The resolutions
    /// are remembered, so that check costs no file system call after the first.
    pub(crate) fn lexical_file_id<'p>(&self, reader_idx: usize, p: &'p Path, p_clean: bool) -> Option<(u32, &'p str)> {
        let (reader, file) = (self.readers.get(reader_idx)?, p.to_str()?);
        let mut forms = std::iter::once((file, None)).chain(self.stored_forms_of_absolute(reader_idx, p, p_clean).into_iter().flatten().map(|(s, base)| (s, Some(base))));
        let (fid, spelling, base) = forms.find_map(|(s, base)| self.reader_find_file_id(reader_idx, s).map(|fid| (fid, s, base)))?;
        let stored = Path::new(reader.get_file(fid));
        if stored.components().any(|c| c == Component::ParentDir) {
            let stored_abs = base.filter(|_| stored.is_relative()).map_or_else(|| stored.to_path_buf(), |b| b.join(stored));
            if canonicalize_cached(&stored_abs) != canonicalize_cached(p) {
                return None;
            }
        }
        Some((fid, spelling))
    }
}
