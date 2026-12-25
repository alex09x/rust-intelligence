/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Multi-root workspace tracking, dynamic folder addition/removal, and cross-workspace queries.

use ridx_format::WorkspaceIndex;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub struct MultiRootWorkspace {
    pub(crate) moves: super::live_move::Moves,
    roots: Vec<(PathBuf, WorkspaceIndex)>,
    /// Per root, the path its index was opened by when that is not the root itself (`W/target/ridx`, a variant
    /// directory, an index kept elsewhere): removing that path removes the root, and only it (review of 6b8ee66c).
    opened_as: Vec<(PathBuf, PathBuf)>,
    /// Per root, an index opened off the server loop (by the run that published it), to load in place of opening it on
    /// the loop: a workspace of 1,090 crates takes 0.85 s to open.
    ready: Vec<(PathBuf, WorkspaceIndex)>,
    /// Per root, its published index while a session index answers for it: going back after a save takes a look at its
    /// manifest, where opening it again read every shard on the loop (2.2 s on 1,090 crates with a build running).
    published: Vec<(PathBuf, WorkspaceIndex)>,
}

impl Default for MultiRootWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiRootWorkspace {
    pub fn new() -> Self {
        Self { moves: Default::default(), roots: Vec::new(), opened_as: Vec::new(), ready: Vec::new(), published: Vec::new() }
    }

    pub(crate) fn prepare_moves(&mut self, ov: &crate::overlay::OverlayManager) {
        self.moves.refresh(&self.roots, ov);
    }

    pub(crate) fn observe_moves(&mut self, msg: &Value, ov: &crate::overlay::OverlayManager) {
        if msg.get("id").is_none() {
            self.moves.observe(msg);
        } else if super::live_move::handles(msg["method"].as_str().unwrap_or("")) {
            self.moves.prioritize(msg);
            self.prepare_moves(ov);
        }
    }

    /// Answers for `root` from its session index `ws`, keeping the published index it replaces (not a session index
    /// before it) to go back to.
    pub fn replace_with_session(&mut self, root: &Path, ws: WorkspaceIndex) -> Option<&WorkspaceIndex> {
        let at = self.roots.iter().position(|(r, _)| r == root)?;
        let before = std::mem::replace(&mut self.roots[at].1, ws);
        if !self.published.iter().any(|(r, _)| r == root) {
            self.published.push((root.to_path_buf(), before));
        }
        Some(&self.roots[at].1)
    }

    /// Compare disk edits against the published source, even while a session
    /// index still contains a buffer the editor just closed.
    pub(crate) fn published_hash(&self, root: &Path, file: &str) -> Option<u64> {
        self.published.iter().find(|(r, _)| r == root)?.1.source_hash_for_file(file)
    }

    /// The published index of `root` kept while a session index answered, if any.
    pub fn take_published(&mut self, root: &Path) -> Option<WorkspaceIndex> {
        let at = self.published.iter().position(|(r, _)| r == root)?;
        Some(self.published.swap_remove(at).1)
    }

    /// `ws`, opened off the server loop, is the index to load next for `root`.
    pub fn set_ready(&mut self, root: PathBuf, ws: WorkspaceIndex) {
        self.ready.retain(|(r, _)| r != &root);
        self.ready.push((root, ws));
    }

    /// The index opened off the loop for `root`, if any.
    pub fn take_ready(&mut self, root: &Path) -> Option<WorkspaceIndex> {
        let at = self.ready.iter().position(|(r, _)| r == root)?;
        Some(self.ready.swap_remove(at).1)
    }

    /// The indexes of the roots `held` does not hold back.
    pub fn workspaces_mut_except(&mut self, held: impl Fn(&Path) -> bool) -> impl Iterator<Item = &mut WorkspaceIndex> {
        self.roots.iter_mut().filter(move |(r, _)| !held(r)).map(|(_, ws)| ws)
    }

    /// Loads every index opened off the loop for a root it has; returns those it loaded.
    pub fn load_ready(&mut self) -> Vec<&WorkspaceIndex> {
        let ready = std::mem::take(&mut self.ready);
        let mut loaded = Vec::new();
        for (root, ws) in ready {
            if let Some(i) = self.roots.iter().position(|(r, _)| r == &root) {
                self.roots[i].1 = ws;
                self.published.retain(|(r, _)| r != &root);
                loaded.push(i);
            }
        }
        self.roots.iter().enumerate().filter(|(i, _)| loaded.contains(i)).map(|(_, (_, ws))| ws).collect()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.roots.len()
    }

    /// The roots an index is loaded for (canonical), whatever the index records as its workspace root: a lone `.ridx`
    /// opened with `--index-path` records none (review of b3d0d293).
    pub fn roots(&self) -> impl Iterator<Item = &Path> {
        self.roots.iter().map(|(r, _)| r.as_path())
    }

    pub fn clear(&mut self) {
        self.moves = Default::default();
        self.roots.clear();
        self.opened_as.clear();
        self.ready.clear();
        self.published.clear();
    }

    /// Answers for the root `root` (canonical) from `ws` from now on; `None` when there is no such root.
    pub fn replace_index(&mut self, root: &Path, ws: WorkspaceIndex) -> Option<&WorkspaceIndex> {
        let slot = self.roots.iter_mut().find(|(r, _)| r == root)?;
        slot.1 = ws;
        Some(&slot.1)
    }

    pub fn open_from_folders(&mut self, paths: &[PathBuf]) {
        for p in paths {
            self.add_root(p.clone());
        }
    }

    pub fn add_root(&mut self, path: PathBuf) -> bool {
        let norm_path = ridx_format::canonicalize_best_effort(&path);
        let root_dir = if norm_path.is_file() {
            if norm_path.file_name().and_then(|n| n.to_str()) == Some("Cargo.toml") {
                norm_path.parent().unwrap_or(&norm_path).to_path_buf()
            } else if norm_path.extension().and_then(|e| e.to_str()) == Some("ridx") {
                let mut dir = norm_path.parent().unwrap_or(&norm_path);
                while let Some(parent) = dir.parent() {
                    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if name == ".ridx" || name == "ridx" || name == "target" || name == "variants" {
                        dir = parent;
                    } else {
                        break;
                    }
                }
                dir.to_path_buf()
            } else {
                norm_path.parent().unwrap_or(&norm_path).to_path_buf()
            }
        } else {
            norm_path.clone()
        };

        if self.roots.iter().any(|(p, _)| p == &root_dir || p == &norm_path) || self.opened_as.iter().any(|(_, o)| o == &norm_path) {
            return false;
        }

        if let Ok(ws) = WorkspaceIndex::open(&norm_path) {
            // An index opened by where it is kept (`W/target/ridx`, flat or with a manifest, a variant directory, a shard,
            // one kept elsewhere) answers for the workspace it records (`W`): the guard of a failed index and the choice of
            // the index answering a file go by the same roots (reviews of 3e51faf9 and 6b8ee66c). A source folder (with a
            // `Cargo.toml`) is the root it was opened as.
            let source_folder = norm_path.is_dir() && norm_path.join("Cargo.toml").is_file();
            let recorded = ws.workspace_root().map(ridx_format::canonicalize_best_effort).filter(|_| !source_folder);
            let root_dir = recorded.unwrap_or(root_dir);
            // Roots and the paths indexes were opened by are one namespace: a root that is another root's alias would make
            // removing it remove both (review of f3de5a56).
            if self.roots.iter().any(|(p, _)| p == &root_dir) || self.opened_as.iter().any(|(_, o)| o == &root_dir) {
                return false;
            }
            if root_dir != norm_path {
                self.opened_as.push((root_dir.clone(), norm_path));
            }
            self.roots.push((root_dir, ws));
            return true;
        }
        false
    }

    pub fn remove_root(&mut self, path: &Path) -> bool {
        let norm_path = ridx_format::canonicalize_best_effort(path);
        let before_len = self.roots.len();
        // A root named exactly is removed alone; only a path no root has is taken for an alias.
        let exact = self.roots.iter().any(|(p, _)| p == &norm_path || p == path);
        let opened: Vec<PathBuf> = if exact { Vec::new() } else { self.opened_as.iter().filter(|(_, o)| o == &norm_path).map(|(r, _)| r.clone()).collect() };
        self.roots.retain(|(p, ws)| {
            if exact {
                return !(p == &norm_path || p == path);
            }
            if opened.contains(p) {
                return false;
            }
            if ws.paths().iter().any(|ip| ip == path || ip == &norm_path || ridx_format::canonicalize_best_effort(ip) == norm_path) {
                return false;
            }
            true
        });
        let roots = &self.roots;
        self.opened_as.retain(|(r, _)| roots.iter().any(|(p, _)| p == r));
        self.published.retain(|(r, _)| roots.iter().any(|(p, _)| p == r));
        self.roots.len() < before_len
    }

    pub fn find_workspace_for_path(&self, file_path: &Path) -> Option<&WorkspaceIndex> {
        if self.roots.len() <= 1 {
            return self.roots.first().map(|(_, ws)| ws);
        }
        let canon = ridx_format::canonicalize_cached(file_path);
        let mut best_match: Option<(usize, &WorkspaceIndex)> = None;

        for (root, ws) in &self.roots {
            if canon.starts_with(root) {
                let match_len = root.as_os_str().len();
                if let Some((best_len, _)) = best_match {
                    if match_len > best_len {
                        best_match = Some((match_len, ws));
                    }
                } else {
                    best_match = Some((match_len, ws));
                }
            }
        }

        // The source of a library is in none of them. One may not have that library.
        let with_library = || self.all_workspaces().find(|ws| file_path.to_str().is_some_and(|file| super::closed_files::has_source(ws, file)));
        best_match.map(|(_, ws)| ws).or_else(with_library).or_else(|| self.roots.first().map(|(_, ws)| ws))
    }

    pub fn first_workspace(&self) -> Option<&WorkspaceIndex> {
        self.roots.first().map(|(_, ws)| ws)
    }

    pub fn all_workspaces(&self) -> impl Iterator<Item = &WorkspaceIndex> {
        self.roots.iter().map(|(_, ws)| ws)
    }

    pub fn all_workspaces_mut(&mut self) -> impl Iterator<Item = &mut WorkspaceIndex> {
        self.roots.iter_mut().map(|(_, ws)| ws)
    }

    pub fn warm_background_caches(&self) {
        for (_, ws) in &self.roots {
            ws.warm_background_caches();
        }
    }

    pub fn reload_all_if_modified(&mut self) -> bool {
        let mut any_reloaded = false;
        for (_, ws) in &mut self.roots {
            if let Ok(true) = ws.reload_if_modified() {
                any_reloaded = true;
            }
        }
        any_reloaded
    }

    /// Applies the client's folder change and returns the added folders lifted to their Cargo workspaces,
    /// the roots the caller indexes.
    pub fn handle_did_change_workspace_folders(&mut self, msg: &Value) -> Vec<PathBuf> {
        let mut added_roots = Vec::new();
        if let Some(event) = msg.get("params").and_then(|p| p.get("event")) {
            if let Some(removed) = event.get("removed").and_then(|r| r.as_array()) {
                for item in removed {
                    if let Some(uri) = item.get("uri").and_then(|u| u.as_str()) {
                        let path = super::protocol::uri_to_path(uri);
                        self.remove_root(Path::new(&path));
                    }
                }
            }
            if let Some(added) = event.get("added").and_then(|a| a.as_array()) {
                for item in added {
                    if let Some(uri) = item.get("uri").and_then(|u| u.as_str()) {
                        let path = super::protocol::uri_to_path(uri);
                        for root in super::cargo_root::workspace_roots(vec![PathBuf::from(path)]) {
                            self.add_root(root.clone());
                            if !added_roots.contains(&root) {
                                added_roots.push(root);
                            }
                        }
                    }
                }
            }
        }
        added_roots
    }

    #[inline]
    pub fn doc_ws(&self, msg: &Value) -> Option<&WorkspaceIndex> {
        let uri = msg["params"]["textDocument"]["uri"].as_str().unwrap_or("");
        let file = super::protocol::uri_to_path(uri);
        self.find_workspace_for_path(Path::new(&file))
    }

    /// The workspace of the item of a hierarchy that `msg` asks about.
    pub fn item_ws(&self, msg: &Value) -> Option<&WorkspaceIndex> {
        self.find_workspace_for_path(Path::new(&super::protocol::uri_to_path(msg["params"]["item"]["uri"].as_str().unwrap_or(""))))
    }

    pub fn resolve_code_action_ws(&self, msg: &Value) -> Option<&WorkspaceIndex> {
        let uri = msg["params"]
            .get("data")
            .and_then(|d| d.get("uri"))
            .and_then(|u| u.as_str())
            .or_else(|| msg["params"].get("edit").and_then(|e| e.get("changes")).and_then(|c| c.as_object()).and_then(|m| m.keys().next().map(|s| s.as_str())));
        uri.and_then(|u| {
            let p = super::protocol::uri_to_path(u);
            self.find_workspace_for_path(Path::new(&p))
        })
    }

    pub fn check_file_provenance(&self, file: &str, text: &str) -> bool {
        let text_hash = ridx_format::normalized_source_hash(text.as_bytes());
        self.find_workspace_for_path(Path::new(file)).and_then(|ws| ws.source_hash_for_file(file)) == Some(text_hash)
    }

    pub fn source_hash_for_file(&self, file: &str) -> Option<u64> {
        self.find_workspace_for_path(Path::new(file)).and_then(|ws| ws.source_hash_for_file(file))
    }
    /// `file` changed on disk, or a document that had another text was closed.
    pub fn file_changed(&self, file: &str) {
        if let Some(ws) = self.find_workspace_for_path(Path::new(file)) {
            super::navigation::live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).file_changed(Path::new(file));
        }
    }

    pub fn handle_file_event(&mut self, method: &str, msg: &Value, overlay_mgr: &mut crate::overlay::OverlayManager, conv: &mut super::protocol::PositionConverter) {
        if method == "workspace/didRenameFiles" {
            if let Some(files) = msg["params"]["files"].as_array() {
                for op in files {
                    let old_uri = op["oldUri"].as_str().unwrap_or("");
                    let new_uri = op["newUri"].as_str().unwrap_or("");
                    overlay_mgr.rename(&super::protocol::uri_to_path(old_uri), new_uri, &super::protocol::uri_to_path(new_uri));
                }
            }
        } else if method == "workspace/didDeleteFiles" {
            if let Some(files) = msg["params"]["files"].as_array() {
                for op in files {
                    let uri = op["uri"].as_str().unwrap_or("");
                    overlay_mgr.close(&super::protocol::uri_to_path(uri));
                }
            }
        }
        for ws in self.all_workspaces_mut() {
            super::sync_reloaded_index(ws, overlay_mgr);
        }
        conv.clear();
    }
}

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
