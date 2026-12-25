/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! One worker runs saved-file checks serially. While it checks a root, edits replace
//! the generation requested for that root. Only the last one needs another pass.

use super::{run_check_internal, FlycheckState};

/// The key the worker adds to each notification it hands to the server: the root it checked.
pub(super) const ROOT_KEY: &str = "ridxRoot";
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(super) struct Check {
    pub(super) root: PathBuf,
    due: Instant,
    /// Zero means cancelled. A newer generation suppresses output but lets Cargo finish.
    pub(super) latest: Arc<AtomicU64>,
}

impl FlycheckState {
    /// Runs no `cargo check` for a client whose `initialize` params say `initializationOptions: {"checkOnSave": false}`, as rust-analyzer does,
    /// also not the one at the start. In a large workspace that check compiles everything a second time (issue #119). `RIDX_CHECK_ON_SAVE=0`
    /// says the same. The compiler's diagnostics of an edited file come with the index of its text, and are none of these.
    pub fn set_client(&self, params: &serde_json::Value) {
        let asked = &params["initializationOptions"]["checkOnSave"];
        if *asked == false || asked["enable"] == false || std::env::var("RIDX_CHECK_ON_SAVE").is_ok_and(|on| on == "0") {
            self.is_off.store(true, Ordering::Relaxed);
        }
    }

    /// The server took `diag` of generation `gen`: a clear (no diagnostics) of a root's URI ends what that root has to
    /// clear there, unless a newer check of the root started since (it may have published the URI again: review of
    /// 3650f8e3). Checked under the lock a worker registers a check with, so none starts in between.
    pub fn clear_delivered(&self, gen: u64, diag: &serde_json::Value) {
        let (Some(root), Some(uri)) = (diag.get(ROOT_KEY).and_then(serde_json::Value::as_str), diag["params"]["uri"].as_str()) else { return };
        if !diag["params"]["diagnostics"].as_array().is_some_and(|d| d.is_empty()) {
            return;
        }
        let gens = self.root_generation.lock().unwrap_or_else(|e| e.into_inner());
        if gens.get(Path::new(root)).is_some_and(|&g| g == gen) {
            if let Some(uris) = self.published_uris.lock().unwrap_or_else(|e| e.into_inner()).get_mut(Path::new(root)) {
                uris.remove(uri);
            }
        }
    }

    /// Whether diagnostics of generation `gen` are still to publish: those of a root (`ridxRoot`, set by the worker)
    /// until a newer check of that same root starts, others while no newer check of any root did. A check requested
    /// for another root no longer drops a root's finished results (review of 11310378).
    pub fn is_current(&self, gen: u64, diag: &serde_json::Value) -> bool {
        match diag.get(ROOT_KEY).and_then(serde_json::Value::as_str) {
            Some(root) => self.root_generation.lock().unwrap_or_else(|e| e.into_inner()).get(Path::new(root)).is_none_or(|&g| g == gen),
            None => gen == self.current_generation(),
        }
    }

    /// Triggers an asynchronous background cargo check, publishing diagnostics via notifier.
    pub fn trigger_check(&self, workspace_root: &Path) {
        self.trigger_checks(vec![workspace_root.to_path_buf()]);
    }

    pub(crate) fn saved_checks(&self, roots: Vec<PathBuf>) {
        self.enqueue(roots, Instant::now() + Duration::from_secs(2));
    }

    /// An empty queue gives the caller ownership of starting the worker. The worker
    /// removes its last entry and retires under this same lock.
    pub fn trigger_checks(&self, roots: Vec<PathBuf>) {
        self.enqueue(roots, Instant::now());
    }

    fn enqueue(&self, roots: Vec<PathBuf>, due: Instant) {
        // `cargo check` runs build scripts and procedural macros: none with `buildScripts: false`.
        if roots.is_empty() || crate::indexer::no_build::enabled() || self.is_off.load(Ordering::Relaxed) {
            return;
        }
        let mut pending = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let start = pending.is_empty();
        let next = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut generations = self.root_generation.lock().unwrap_or_else(|e| e.into_inner());
            for root in roots {
                generations.insert(root.clone(), next);
                if let Some(check) = pending.iter_mut().find(|c| c.root == root) {
                    check.due = due;
                    check.latest.store(next, Ordering::SeqCst);
                } else {
                    pending.push_back(Check { root, due, latest: Arc::new(AtomicU64::new(next)) });
                }
            }
        }
        if !start {
            return;
        }

        let running_child = Arc::clone(&self.running_child);
        let published_uris = Arc::clone(&self.published_uris);
        let latest_diagnostics = Arc::clone(&self.latest_diagnostics);
        let notifier = Arc::clone(&self.notifier);
        let queue = Arc::clone(&self.queue);
        let mut owner = pending.front().unwrap().latest.clone();
        let handle = std::thread::Builder::new().name("flycheck-worker".into()).spawn(move || loop {
            let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
            if owner.load(Ordering::SeqCst) == 0 {
                break;
            }
            let Some((i, first)) = q.iter().enumerate().min_by_key(|(_, c)| c.due) else { break };
            let wait = first.due.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                drop(q);
                std::thread::sleep(wait.min(Duration::from_millis(50)));
                continue;
            }
            q.swap(0, i);
            let check = q.front().unwrap().clone();
            let my_gen = check.latest.load(Ordering::SeqCst);
            drop(q);
            if my_gen == 0 {
                break;
            }
            let root = &check.root;
            let _ = run_check_internal(root, my_gen, &check.latest, &running_child, &published_uris, &latest_diagnostics, |gen, mut notif| {
                notif[ROOT_KEY] = root.display().to_string().into();
                if let Some(ref cb) = *notifier.lock().unwrap() {
                    cb(gen, notif);
                }
                Ok(())
            });
            let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
            let latest = check.latest.load(Ordering::SeqCst);
            if latest == 0 {
                break;
            }
            let Some(entry) = q.pop_front() else { break };
            if latest != my_gen {
                // Give other folders a turn even when this one is saved continuously.
                q.push_back(entry);
            }
            // Cancel drains the queue and zeroes each ticket. Follow a live
            // entry so a sleeping worker cannot pick up a replacement queue.
            let Some(front) = q.front() else { break };
            owner = front.latest.clone();
        });

        if let Ok(h) = handle {
            let mut guard = self.worker_handle.lock().unwrap();
            *guard = Some(h);
        } else {
            pending.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Review of 11310378: root A's finished results were dropped when a check of root B started before the server
    /// took them.
    #[test]
    fn test_a_result_is_stale_only_after_a_newer_check_of_its_root() {
        let state = FlycheckState::new();
        let (a, b) = (Path::new("/w/a"), Path::new("/w/b"));
        let gen_a = state.current_generation();
        state.root_generation.lock().unwrap().insert(a.to_path_buf(), gen_a);
        let result_a = json!({ (ROOT_KEY): a.display().to_string() });
        state.cancel(); // a check of B is requested
        state.root_generation.lock().unwrap().insert(b.to_path_buf(), state.current_generation());
        assert!(state.is_current(gen_a, &result_a), "B's check leaves A's result current");
        assert!(!state.is_current(gen_a, &json!({})), "a result without a root follows the global generation");
        state.root_generation.lock().unwrap().insert(a.to_path_buf(), state.current_generation());
        assert!(!state.is_current(gen_a, &result_a), "a newer check of A makes it stale");
    }

    /// A client can have none of them, also not the one at the start (issue #119).
    #[test]
    fn test_a_client_turns_the_checks_off() {
        for (options, is_off) in [
            (json!({ "checkOnSave": false }), true),
            (json!({ "checkOnSave": { "enable": false } }), true),
            (json!({ "checkOnSave": true }), false),
            (json!({ "checkOnSave": { "enable": true } }), false),
            (json!({ "lowMemory": false }), false),
            (json!(null), false),
        ] {
            let state = FlycheckState::new();
            state.set_client(&json!({ "initializationOptions": options }));
            assert_eq!(state.is_off.load(Ordering::Relaxed), is_off, "{options}");
            if is_off {
                state.trigger_check(Path::new("/w/a"));
                state.saved_checks(vec!["/w/a".into()]);
                assert!(!state.has_pending_checks() && state.current_generation() == 0, "{options}");
            }
        }
    }

    /// Review of 503071cb: a clear dropped as stale lost the URI, and no later check cleared it again.
    #[test]
    fn test_a_uri_stays_to_clear_until_its_clear_is_taken() {
        let state = FlycheckState::new();
        let root = Path::new("/w/a");
        state.published_uris.lock().unwrap().insert(root.to_path_buf(), ["file:///w/a/x.rs".to_string()].into());
        let note = |diags: serde_json::Value| json!({ (ROOT_KEY): root.display().to_string(), "params": { "uri": "file:///w/a/x.rs", "diagnostics": diags } });
        let gen = state.current_generation();
        state.root_generation.lock().unwrap().insert(root.to_path_buf(), gen);
        state.clear_delivered(gen, &note(json!([{ "message": "w" }])));
        assert_eq!(state.published_uris.lock().unwrap()[root].len(), 1, "a diagnostic is not a clear");
        // Review of 3650f8e3: a newer check of the root started (and may have published the URI again).
        state.root_generation.lock().unwrap().insert(root.to_path_buf(), gen + 1);
        state.clear_delivered(gen, &note(json!([])));
        assert_eq!(state.published_uris.lock().unwrap()[root].len(), 1, "an older clear leaves the newer check's URI");
        state.clear_delivered(gen + 1, &note(json!([])));
        assert!(state.published_uris.lock().unwrap()[root].is_empty(), "the clear of the current check taken: nothing left to clear");
    }
}
