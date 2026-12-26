/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::lsp::{dispatch::workspace_root_of, presentation::flycheck::FlycheckState, protocol::uri_to_path, MultiRootWorkspace};
use serde_json::Value;
use std::collections::BTreeSet;

/// Cargo may write the lock while building the very index that records its
/// digest. Check that digest outside the reindex mutex, only for lock events.
pub(super) fn published_lock(root: &Path) -> Option<u64> {
    #[derive(serde::Deserialize)]
    struct Manifest {
        cargo_lock_hash: String,
    }
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(root.join(MANIFEST)).ok()?).ok()?;
    u64::from_str_radix(&manifest.cargo_lock_hash, 16).ok()
}

impl RootState {
    pub(super) fn cover_generated_lock(&mut self, lock: &Path, published: Option<u64>) {
        if published.is_some() && self.seen.get(lock) == Some(&published) && self.changed.get(lock).is_some_and(|&run| run > self.run) {
            self.changed.insert(lock.to_owned(), self.run);
            if self.changed.values().all(|&run| run <= self.run) {
                self.pending = self.run;
                self.again = false;
            }
        }
    }
}

// Include the handoff from the message loop to the hashing thread in server status.
// A panic or an early return must also release the reservation.
pub(crate) struct Batch {
    received: Arc<Mutex<Vec<PathBuf>>>,
    /// Those of the files in it.
    roots: Vec<PathBuf>,
}

impl Drop for Batch {
    fn drop(&mut self) {
        let mut received = self.received.lock().unwrap_or_else(|e| e.into_inner());
        for root in &self.roots {
            received.iter().position(|one| one == root).map(|at| received.swap_remove(at));
        }
    }
}

impl Reindexer {
    /// The first index and flycheck each compile the complete dependency graph.
    /// Avoid running both copies at once. The start check of a folder already indexed ends in milliseconds unless it
    /// compiles too.
    pub(crate) fn startup_checks(&self, mut roots: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut states = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.retain(|root| {
            if let Some(st) = states.get_mut(root).filter(|s| s.running_since.is_some()) {
                st.startup_check = true;
                false
            } else {
                true
            }
        });
        roots
    }

    pub(crate) fn check_deferred(&self, root: &Path) -> bool {
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).get(root).is_some_and(|s| s.startup_check)
    }

    /// Includes failed first builds: their diagnostics still matter. Saves during
    /// the first build are covered by the same check of the latest files.
    pub(crate) fn take_startup_checks(&self, ended: &[PathBuf]) -> Vec<PathBuf> {
        let mut states = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        ended.iter().filter(|path| states.get_mut(*path).is_some_and(|s| s.running_since.is_none() && std::mem::take(&mut s.startup_check))).cloned().collect()
    }

    /// Changes in `roots` are being received until what this gives is dropped.
    pub(crate) fn receive(&self, roots: BTreeSet<PathBuf>) -> Batch {
        let batch = Batch { received: Arc::clone(&self.received), roots: roots.into_iter().collect() };
        self.received.lock().unwrap_or_else(|e| e.into_inner()).extend(batch.roots.iter().cloned());
        batch
    }

    /// Whether files that were reported are still being read: those of `root`, or any.
    pub(crate) fn receiving_changes(&self, root: Option<&Path>) -> bool {
        self.received.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|one| root.is_none_or(|root| one == root))
    }

    pub(crate) fn saved(&self, root: &Path, file: &Path, flycheck: &FlycheckState) {
        let file = ridx_format::canonicalize_best_effort(file);
        if file.strip_prefix(root).unwrap_or(&file).components().any(|c| c.as_os_str() == "target") {
            return;
        }
        self.trigger_for_change(root, &file);
        if flycheck.mark_saved_for_check(&file) && !self.check_deferred(root) {
            flycheck.saved_checks(vec![root.to_owned()]);
        }
    }

    pub(crate) fn watched(&self, msg: &Value, mr: &MultiRootWorkspace, flycheck: Arc<FlycheckState>) {
        let changes: Vec<_> = msg["params"]["changes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|change| {
                let file = uri_to_path(change["uri"].as_str()?);
                mr.file_changed(&file);
                let file = PathBuf::from(file);
                Some((workspace_root_of(mr, self, &file)?, file))
            })
            .collect();
        if changes.is_empty() {
            return;
        }
        let reindex = self.clone();
        let batch = self.receive(changes.iter().map(|(root, _)| root.clone()).collect());
        // Zed can report a whole tree on rescan. Keep its disk reads off the server loop.
        std::thread::spawn(move || {
            let _batch = batch;
            let mut roots = Vec::new();
            for (root, file) in changes {
                let file = ridx_format::canonicalize_best_effort(&file);
                reindex.trigger_for_change(&root, &file);
                if is_checked_source(&root, &file) && flycheck.mark_changed_for_check(&file) && !roots.contains(&root) && !reindex.check_deferred(&root) {
                    roots.push(root);
                }
            }
            if !roots.is_empty() {
                flycheck.saved_checks(roots);
            }
        });
    }

    pub(crate) fn updating_file(&self, file: &Path) -> bool {
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).values().any(|s| s.changed.contains_key(file) && (s.running_since.is_some() || s.opened.is_some()))
    }
}

/// The `client/registerCapability` request asking the client to report changes of the files the index is built
/// from, as rust-analyzer registers them.
pub fn watch_registration(id: Value) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "client/registerCapability",
        "params": { "registrations": [{
            "id": "ridx-watched-files",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": { "watchers": [{ "globPattern": "**/*.rs" }, { "globPattern": "**/Cargo.toml" }, { "globPattern": "**/Cargo.lock" }] }
        }] }
    })
}

/// Whether a watched-file event for `file` under `root` is about a Rust source the compiler checks: not one in a build
/// directory (the index's own snapshots under `target/`).
pub fn is_checked_source(root: &Path, file: &Path) -> bool {
    file.extension().is_some_and(|e| e == "rs") && !file.strip_prefix(root).unwrap_or(file).components().any(|c| c.as_os_str() == "target")
}

/// The `workspace/*/refresh` requests a client announces in its workspace capabilities, sent once a reindex is
/// loaded: what it shows from the old index is fetched again only when it is told.
pub fn refresh_methods(workspace_caps: &Value) -> Vec<&'static str> {
    [("inlayHint", "workspace/inlayHint/refresh"), ("semanticTokens", "workspace/semanticTokens/refresh"), ("codeLens", "workspace/codeLens/refresh")]
        .into_iter()
        .filter(|(cap, _)| workspace_caps[cap]["refreshSupport"].as_bool() == Some(true))
        .map(|(_, method)| method)
        .collect()
}
