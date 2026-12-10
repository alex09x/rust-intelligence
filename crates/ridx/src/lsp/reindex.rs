/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Reindexing on change. The index answers navigation, references and rename for what was compiled; an edit reaches
//! it once `ridx index` has run again, which the server then picks up by itself (the manifest changes on disk). So a
//! save in an indexed workspace, or a source file changed outside the editor (a checkout, a pull), starts
//! `ridx index <root>` in the background: one run per root at a time, the changes made while it runs folded into one
//! more run after it. A Cargo workspace opened without an index gets its first one the same way, as rust-analyzer
//! analyzes any project it opens. `RIDX_REINDEX_ON_SAVE=0` turns both off.

use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use super::reindex_log::{failure_reason, index_command, REINDEX_LOG};

/// What a finished `ridx index` publishes: a root without it has no index.
const MANIFEST: &str = "target/ridx/ridx_manifest.json";

#[derive(Default)]
struct RootState {
    /// When the current run started; `None` while idle.
    running_since: Option<SystemTime>,
    /// Another run was asked for while this one runs.
    again: bool,
    /// The number of the latest run started.
    run: u64,
    /// The run that reads the last change recorded (`0`: none recorded).
    pending: u64,
    /// The latest run whose index the server took to load.
    covered: u64,
    /// The content (a hash; `None`: no file) of each changed file as it was recorded: the run `pending` reads it, so
    /// the same content again is no change (Zed reports a save twice; a sync keeping the old mtime is one: prod-code,
    /// m=20734, where the mtime said the last run had read it).
    seen: HashMap<PathBuf, Option<u64>>,
    /// Each file changed that no loaded index covers yet, with the run that reads it (`ridx/status`: what answers from
    /// the loaded index may not see, while a run rebuilds it; prod-code #2101).
    changed: std::collections::BTreeMap<PathBuf, u64>,
    /// Why the last run failed, `None` after a run that succeeded (`ridx/status`).
    last_error: Option<String>,
    /// Which registration of the root this is: a run of one removed (and maybe added again) is not taken.
    registration: u64,
    /// The index the last run published, opened by that run: opening a workspace of 1,090 crates reads every shard for
    /// 0.85 s, and on the server loop the requests typed meanwhile waited for it.
    opened: Option<ridx_format::WorkspaceIndex>,
}

static REGISTRATIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Background reindexing per workspace root. A clone shares the state (the watched-file events are taken off the
/// request loop with one).
#[derive(Default, Clone)]
pub struct Reindexer {
    roots: Arc<Mutex<HashMap<PathBuf, RootState>>>,
    /// The roots whose run ended successfully since the server last looked, with the run's number.
    finished: Arc<Mutex<Vec<(PathBuf, u64)>>>,
    /// Every run that ended since the progress last looked, failed or not: a run starting and failing between two
    /// looks at `running` still shows in the progress (review of b3d0d293).
    ended: Arc<Mutex<Vec<PathBuf>>>,
    /// Workspace folders from `initialize`, indexed once the client is `initialized` (its progress then shows).
    queued: Arc<Mutex<Vec<PathBuf>>>,
}

impl Reindexer {
    pub fn new() -> Self {
        Self::default()
    }

    /// The roots whose run ended successfully since the last call: the server then loads the new index (a first one
    /// as a new root) and asks the client to fetch again what came from the old one (the watched-file events of a
    /// run arrive while it runs).
    /// The changes recorded before each run are covered from now on: the server loads its index before the next message.
    pub fn take_finished(&self) -> Vec<PathBuf> {
        let taken = std::mem::take(&mut *self.finished.lock().unwrap_or_else(|e| e.into_inner()));
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        for (root, run) in &taken {
            if let Some(st) = roots.get_mut(root) {
                st.covered = st.covered.max(*run);
                let covered = st.covered;
                st.changed.retain(|_, read_by| *read_by > covered);
            }
        }
        taken.into_iter().map(|(r, _)| r).collect()
    }

    /// Whether a run of `root` is going: the index it publishes comes opened with its end (`take_opened`), and reloading
    /// it on a request meanwhile, once the run published it and while it opened it, read every shard on the loop (0.5 s
    /// on a workspace of 1,090 crates).
    pub fn is_running(&self, root: &Path) -> bool {
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).get(root).is_some_and(|st| st.running_since.is_some())
    }

    /// Whether the index of `root` is on its way from this server's run: the run is going, or it ended and the loop has
    /// not taken the index it opened yet. A request between the end of the run and the loop taking its index found the
    /// manifest changed and read every shard on the loop again (366 ms on a workspace of 519 crates).
    pub fn brings_index(&self, root: &Path) -> bool {
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).get(root).is_some_and(|st| st.running_since.is_some() || st.opened.is_some())
    }

    #[cfg(test)]
    pub(crate) fn mark_running(&self, root: &Path) {
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).entry(root.to_path_buf()).or_default().running_since = Some(SystemTime::now());
    }

    /// As `end_run` leaves `root` after a run that published `index` and opened it.
    #[cfg(test)]
    pub(crate) fn mark_ended_with(&self, root: &Path, index: ridx_format::WorkspaceIndex) {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let st = roots.entry(root.to_path_buf()).or_default();
        st.running_since = None;
        st.opened = Some(index);
    }

    /// The indexes the runs of `finished` opened, to load in place of opening them on the server loop.
    pub fn take_opened(&self, finished: &[PathBuf]) -> Vec<(PathBuf, ridx_format::WorkspaceIndex)> {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        finished.iter().filter_map(|r| roots.get_mut(r).and_then(|st| st.opened.take()).map(|ws| (r.clone(), ws))).collect()
    }

    /// For `ridx/status`: whether a change to `root` was recorded (a save, a watched-file event) that no index loaded
    /// covers yet, a run for it not started, running, or failed (prod-code, m=20734).
    pub fn pending_of(&self, root: &Path) -> bool {
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.get(root).is_some_and(|st| st.pending > st.covered)
    }

    /// For `ridx/status`: the files changed that no loaded index covers yet (sorted), and how long the current run of
    /// `root` has been going, in milliseconds. A client can answer from the loaded index meanwhile, knowing what it may
    /// not see (prod-code #2101: a large workspace rebuilt for most of an hour and every lookup was declined).
    pub fn staleness_of(&self, root: &Path) -> (Vec<PathBuf>, Option<u64>) {
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.get(root).map_or((Vec::new(), None), |st| {
            let files = st.changed.keys().cloned().collect();
            let running = st.running_since.map(|t| t.elapsed().map_or(0, |d| d.as_millis() as u64));
            (files, running)
        })
    }

    /// A workspace folder the client removed: it leaves the roots of the session, with a run's success not yet taken
    /// (review of 2045537b: it loaded the removed workspace again).
    pub fn forget(&self, root: &Path) {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.remove(root);
        self.finished.lock().unwrap_or_else(|e| e.into_inner()).retain(|(r, _)| r != root);
    }

    /// The roots indexed this session, running or not, canonical.
    pub fn roots(&self) -> Vec<PathBuf> {
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect()
    }

    /// Records a failed run of `root` (tests of what the server answers then).
    #[cfg(test)]
    pub fn fail_for_test(&self, root: &Path, error: &str) {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.entry(root.to_path_buf()).or_default().last_error = Some(error.to_string());
    }

    /// For `ridx/status`: whether `root` is being indexed now, and why its last run failed (`None` after one that
    /// succeeded, or before any).
    pub fn status_of(&self, root: &Path) -> (bool, Option<String>) {
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.get(root).map_or((false, None), |st| (st.running_since.is_some(), st.last_error.clone()))
    }

    /// The roots being indexed now and the runs that ended since the last call, read together: a worker ends a run
    /// (`running_since` cleared, the run in `ended`) under the same lock, so a run is in one of them only once (review of
    /// 11a609ef: read apart, an end between the reads closed the progress, and the next look reported it again).
    pub fn progress_snapshot(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let ended = std::mem::take(&mut *self.ended.lock().unwrap_or_else(|e| e.into_inner()));
        let mut running: Vec<PathBuf> = roots.iter().filter(|(_, st)| st.running_since.is_some()).map(|(r, _)| r.clone()).collect();
        running.sort();
        (running, ended)
    }

    /// The roots being indexed now, for the client's progress.
    #[cfg(test)]
    pub fn running(&self) -> Vec<PathBuf> {
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let mut running: Vec<PathBuf> = roots.iter().filter(|(_, st)| st.running_since.is_some()).map(|(r, _)| r.clone()).collect();
        running.sort();
        running
    }

    /// Builds the first index of `root` when it is a Cargo workspace without one, once per session. In Zed on
    /// hl-order-book-server, never indexed, a click on `NativeExecutor` went nowhere: the index answers navigation,
    /// and nothing built it.
    /// Roots are keyed canonical, as the workspace keys them (review of 30e62913: a folder given as `/var/…` and its
    /// files as `/private/var/…` were two roots).
    pub fn index_if_missing(&self, root: &Path) {
        let root = ridx_format::canonicalize_best_effort(root);
        if needs_first_index(&root) && !self.roots.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&root) {
            crate::lsp::logger::log_info(&format!("no index in {}: indexing it", root.display()));
            self.start(&root, None);
        }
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

    /// Indexes the folders queued at `initialize` that have no index, now that the client is `initialized`, and
    /// returns all of them.
    pub fn start_queued(&self) -> Vec<PathBuf> {
        let queued = std::mem::take(&mut *self.queued.lock().unwrap_or_else(|e| e.into_inner()));
        for root in &queued {
            self.index_if_missing(root);
        }
        queued
    }

    /// The root indexed this session that holds `file` (canonical), the innermost: during a first run it is in no
    /// loaded workspace yet, and the nearest `Cargo.toml` above a file is its member crate's.
    pub fn root_for(&self, file: &Path) -> Option<PathBuf> {
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.keys().filter(|r| file.starts_with(r)).max_by_key(|r| r.as_os_str().len()).cloned()
    }

    /// Reindexes `root` in the background for the file `changed` on disk (a save, or a watched-file event), when it
    /// has an index, unless the file lies in a build directory or a run started or asked for since already reads this
    /// content of it: Zed reports a save as a watched-file change too, just before `didSave`.
    pub fn trigger_for_change(&self, root: &Path, changed: &Path) {
        let (root, changed) = (ridx_format::canonicalize_best_effort(root), ridx_format::canonicalize_best_effort(changed));
        if changed.strip_prefix(&root).unwrap_or(&changed).components().any(|c| c.as_os_str() == "target") {
            return;
        }
        // A root whose first index was asked for this session: a save while it runs is one more run after it, and a
        // save after a run that failed (a compile error, say) tries again.
        let first_index_asked = self.roots.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&root);
        if reindex_off() || !(root.join(MANIFEST).is_file() || first_index_asked) {
            return;
        }
        let content = std::fs::read(&changed).ok().map(|b| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            b.hash(&mut h);
            h.finish()
        });
        self.start(&root, Some((changed, content)));
    }

    /// Runs `ridx index root` in the background, for a file changed to `change`'s content.
    fn start(&self, root: &Path, change: Option<(PathBuf, Option<u64>)>) {
        let Some(exe) = ridx_exe() else { return };
        let Some(registration) = self.record(root, change) else { return };
        let roots = Arc::clone(&self.roots);
        let finished = Arc::clone(&self.finished);
        let ended = Arc::clone(&self.ended);
        let root = root.to_path_buf();
        std::thread::spawn(move || loop {
            let started = std::time::Instant::now();
            // The run's output goes to `target/ridx/reindex.log`: why a crate did not build stays readable.
            let log = root.join(REINDEX_LOG);
            let _ = log.parent().map(std::fs::create_dir_all);
            // The run before keeps its log: saves a few seconds apart start a run as one ends, and why that one was slow
            // was gone by the time anyone looked.
            let _ = std::fs::rename(&log, log.with_file_name("reindex.prev.log"));
            let out = std::fs::File::create(&log).map_or_else(|_| Stdio::null(), Stdio::from);
            let ok = index_command(&exe, &root).stderr(out).status().is_ok_and(|s| s.success());
            let msg = format!("reindexed {} in {:.1} s ({}; log {})", root.display(), started.elapsed().as_secs_f64(), if ok { "ok" } else { "failed" }, log.display());
            crate::lsp::logger::log_info(&msg);
            let error = (!ok).then(|| failure_reason(&log));
            let index = if ok {
                ridx_format::WorkspaceIndex::open(&root).map_err(|e| crate::lsp::logger::log_info(&format!("the index of {} did not open after its run: {e}", root.display()))).ok()
            } else {
                None
            };
            if !Self::end_run(&roots, &finished, &ended, &root, registration, error, index) {
                break;
            }
        });
    }

    /// Records a run asked for `root`, for a file changed to `change`'s content (`None`: a first index): the
    /// registration to start it under, or `None` when none starts (one runs, and another is queued after it, or this
    /// content is read already).
    fn record(&self, root: &Path, change: Option<(PathBuf, Option<u64>)>) -> Option<u64> {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let st =
            roots.entry(root.to_path_buf()).or_insert_with(|| RootState { registration: REGISTRATIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed), ..RootState::default() });
        if let Some((file, content)) = change {
            if st.seen.get(&file) == Some(&content) {
                return None;
            }
            // The next run reads it: the one queued after a run, or the one starting now.
            st.pending = st.run + 1;
            st.changed.insert(file.clone(), st.pending);
            st.seen.insert(file, content);
        }
        if st.running_since.is_some() {
            st.again = true;
            return None;
        }
        st.run += 1;
        st.running_since = Some(SystemTime::now());
        Some(st.registration)
    }

    /// Ends the run of `root` under `registration`, failed with `error` or not, with the index it published opened;
    /// whether another one starts now.
    fn end_run(
        roots: &Mutex<HashMap<PathBuf, RootState>>,
        finished: &Mutex<Vec<(PathBuf, u64)>>,
        ended: &Mutex<Vec<PathBuf>>,
        root: &Path,
        registration: u64,
        error: Option<String>,
        index: Option<ridx_format::WorkspaceIndex>,
    ) -> bool {
        let mut roots = roots.lock().unwrap_or_else(|e| e.into_inner());
        // A folder the client removed meanwhile (`forget`), even if added again since, is neither loaded nor run again.
        let Some(st) = roots.get_mut(root).filter(|st| st.registration == registration) else { return false };
        if error.is_none() {
            st.opened = index;
            finished.lock().unwrap_or_else(|e| e.into_inner()).push((root.to_path_buf(), st.run));
        }
        st.last_error = error;
        ended.lock().unwrap_or_else(|e| e.into_inner()).push(root.to_path_buf());
        if std::mem::take(&mut st.again) {
            st.run += 1;
            st.running_since = Some(SystemTime::now());
            true
        } else {
            st.running_since = None;
            false
        }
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

fn reindex_off() -> bool {
    std::env::var("RIDX_REINDEX_ON_SAVE").is_ok_and(|v| v == "0")
}

/// Whether `root` is a Cargo workspace of the user's without an index: not one the toolchain or Cargo's caches hold
/// (a library's sources opened as a folder).
/// With `buildScripts: false`, an index built with them run is no index of this session's either: the compiles of
/// its buffers would load its macros (the driver refuses them).
fn needs_first_index(root: &Path) -> bool {
    let published_without_build_scripts = || {
        let manifest: Option<Value> = std::fs::read(root.join(MANIFEST)).ok().and_then(|b| serde_json::from_slice(&b).ok());
        manifest
            .is_some_and(|m| m["variant_dir"].as_str().is_some_and(|d| Path::new(d).file_name().is_some_and(|n| n.to_string_lossy().starts_with(ridx_format::NO_BUILD_DIR_PREFIX))))
    };
    !reindex_off()
        && !is_cached_source(root)
        && root.join("Cargo.toml").is_file()
        && (!root.join(MANIFEST).is_file() || (crate::indexer::no_build::enabled() && !published_without_build_scripts()))
}

/// Whether `path` lies in sources the toolchain or Cargo's caches hold, not the user's.
pub fn is_cached_source(path: &Path) -> bool {
    let s = path.to_string_lossy().replace('\\', "/");
    [".cargo/registry/", ".cargo/git/", ".rustup/toolchains/"].iter().any(|c| s.contains(c))
}

/// This server's own executable when it is `ridx` (a test binary runs no indexing).
fn ridx_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    (exe.file_stem().and_then(|s| s.to_str()) == Some("ridx")).then_some(exe)
}

#[cfg(test)]
#[path = "reindex_tests.rs"]
mod tests;
