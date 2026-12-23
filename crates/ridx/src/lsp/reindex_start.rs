/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The first run of a root in a session: its first index, or the check that the one on disk is still of its files. No
//! server watched the workspace while none ran, and a newer `ridx-driver` reads none of the libraries an older one
//! compiled (issue #93): `ridx index` compares both, in milliseconds when nothing changed.

use super::*;

impl Reindexer {
    /// Indexes `root` once per session, when it is a Cargo workspace of the user's: builds its first index, or brings
    /// the one it has up to date, its changes pending until then. In Zed on a workspace never indexed a click on a type
    /// went nowhere: the index answers navigation, and nothing built it.
    /// Roots are keyed canonical, as the workspace keys them (review of 30e62913: a folder given as `/var/…` and its
    /// files as `/private/var/…` were two roots).
    pub fn index_at_start(&self, root: &Path) {
        let root = ridx_format::canonicalize_best_effort(root);
        let Some(exe) = ridx_exe().filter(|_| keeps_index(&root)) else { return };
        if let Some(registration) = self.record_start(&root) {
            crate::lsp::logger::log_info(&format!("indexing {}, or checking the index it has", root.display()));
            self.spawn(&root, exe, registration);
        }
    }

    /// The indexes loaded without a folder of the client's (`--index-path`): checked, never built.
    pub fn check_loaded(&self, roots: &[PathBuf]) {
        for root in roots.iter().filter(|r| r.join(MANIFEST).is_file()) {
            self.index_at_start(root);
        }
    }

    /// Runs `ridx index` on `root` though none of its files changed, after the run going if there is one: a session found
    /// the libraries of its index gone. Whether the server runs any.
    pub(crate) fn run_again(&self, root: &Path) -> bool {
        let Some(exe) = ridx_exe().filter(|_| keeps_index(root) && !self.is_chosen_elsewhere(root)) else { return false };
        if let Some(registration) = self.record_mode(root, None, false) {
            self.spawn(root, exe, registration);
        }
        true
    }

    /// Records the first run of `root`: the registration to start it under, or `None` when one was started this session
    /// or an index chosen elsewhere answers for it.
    pub(super) fn record_start(&self, root: &Path) -> Option<u64> {
        let indexed = root.join(MANIFEST).is_file();
        if self.is_chosen_elsewhere(root) {
            return None;
        }
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let st = roots.entry(root.to_path_buf()).or_insert_with(RootState::registered);
        if st.run > 0 || st.running_since.is_some() {
            return None;
        }
        if indexed {
            st.pending = st.run + 1;
            st.start_check = true;
        }
        st.begin()
    }

    /// Notes the index the server was started with (`--index-path`), if any, and the workspace it answers for: its own
    /// is replaced by background runs, one elsewhere is not.
    pub fn answers_from(&self, index_path: Option<&Path>, root: Option<&Path>) {
        let chosen = index_path.map(ridx_format::canonicalize_best_effort);
        let elsewhere = root.filter(|root| chosen.is_some_and(|p| p != *root && p != root.join("target/ridx")));
        *self.chosen_elsewhere.lock().unwrap_or_else(|e| e.into_inner()) = elsewhere.map(Path::to_path_buf);
    }

    fn is_chosen_elsewhere(&self, root: &Path) -> bool {
        self.chosen_elsewhere.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(root)
    }

    /// The manifest the start check of `root` compares its index under; `None` for any other run, and when the shared cache
    /// lacks a file: the index loaded here has it not, and the check may find it made by the run of another server.
    pub(super) fn manifest_to_check(roots: &Mutex<HashMap<PathBuf, RootState>>, root: &Path) -> Option<Vec<u8>> {
        let checking = roots.lock().unwrap_or_else(|e| e.into_inner()).get(root).is_some_and(|st| st.start_check);
        let manifest = checking.then(|| std::fs::read(root.join(MANIFEST)).ok()).flatten();
        manifest.filter(|manifest| !crate::indexer::shared_cache::lacks_any(manifest, &ridx_format::resolve_cache_dir()))
    }

    /// The roots `initialize` queued (the client's folders lifted to their workspaces, or the one of the current
    /// directory when it named none), not yet started.
    pub fn queued_roots(&self) -> Vec<PathBuf> {
        self.queued.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Keeps a workspace folder from `initialize` for `start_queued`.
    pub fn queue_first_index(&self, root: &Path) {
        self.queued.lock().unwrap_or_else(|e| e.into_inner()).push(root.to_path_buf());
    }

    /// Indexes the folders queued at `initialize`, now that the client is `initialized`, and returns them.
    pub fn start_queued(&self) -> Vec<PathBuf> {
        let queued = std::mem::take(&mut *self.queued.lock().unwrap_or_else(|e| e.into_inner()));
        for root in &queued {
            self.index_at_start(root);
        }
        queued
    }
}

impl RootState {
    pub(super) fn registered() -> Self {
        RootState { registration: REGISTRATIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed), ..RootState::default() }
    }

    /// Whether the run ending now was the start check and the loaded index is up to date: nothing is loaded again, and
    /// the client keeps what it has.
    pub(super) fn ends_unchanged(&mut self, error: Option<&str>, unchanged: bool) -> bool {
        let done = std::mem::take(&mut self.start_check) && error.is_none() && unchanged;
        if done {
            self.cover(self.run);
        }
        done
    }

    /// The changes recorded before `run` started are in the index the server has.
    pub(super) fn cover(&mut self, run: u64) {
        self.covered = self.covered.max(run);
        let covered = self.covered;
        self.changed.retain(|_, read_by| *read_by > covered);
    }
}

/// Whether the server indexes `root` by itself: a Cargo workspace of the user's, not one the toolchain or Cargo's
/// caches hold (a library's sources opened as a folder).
fn keeps_index(root: &Path) -> bool {
    !reindex_off() && !is_cached_source(root) && root.join("Cargo.toml").is_file()
}

#[cfg(test)]
#[path = "reindex_start_tests.rs"]
mod tests;
