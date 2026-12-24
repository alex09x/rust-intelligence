/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Asynchronous background flycheck and compiler diagnostics publisher.

pub use super::compiler_message::{find_ridx_driver, find_ridx_driver_with, parse_compiler_message};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

#[inline]
fn kill_child_process_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 1 {
            unsafe {
                extern "C" {
                    fn kill(pid: i32, sig: i32) -> i32;
                }
                let _ = kill(-pid, 9);
            }
        }
    }
    let _ = child.kill();
}

pub type FlycheckCallback = Box<dyn Fn(u64, Value) + Send + Sync>;

#[derive(Default, Clone)]
pub struct CachedDiagnostic {
    pub items: Vec<Value>,
    pub baseline: Option<String>,
}

pub struct FlycheckState {
    running_child: Arc<Mutex<Option<(u64, Child)>>>,
    generation: Arc<AtomicU64>,
    published_uris: Arc<Mutex<HashMap<PathBuf, HashSet<String>>>>,
    latest_diagnostics: Arc<Mutex<HashMap<String, CachedDiagnostic>>>,
    active_diagnostic_uris: Arc<Mutex<HashSet<String>>>,
    worker_handle: Arc<Mutex<Option<JoinHandle<()>>>>,
    notifier: Arc<Mutex<Option<FlycheckCallback>>>,
    /// The text on disk when a check was last requested, shared by all event sources.
    checked_sources: Arc<Mutex<HashMap<PathBuf, u64>>>,
    /// One entry per root, including the check in progress at the front.
    queue: Arc<Mutex<std::collections::VecDeque<queue::Check>>>,
    /// The latest requested generation per root, including results awaiting delivery.
    root_generation: Arc<Mutex<HashMap<PathBuf, u64>>>,
    /// The compiler's diagnostics on the text of the session indexes answering, which stand in for the check's.
    pub session: super::session_diag::SessionDiagnostics,
}

#[path = "flycheck_queue.rs"]
mod queue;

impl Default for FlycheckState {
    fn default() -> Self {
        Self {
            running_child: Arc::new(Mutex::new(None)),
            generation: Arc::new(AtomicU64::new(0)),
            published_uris: Arc::default(),
            latest_diagnostics: Arc::default(),
            active_diagnostic_uris: Arc::default(),
            worker_handle: Arc::new(Mutex::new(None)),
            notifier: Arc::new(Mutex::new(None)),
            checked_sources: Arc::default(),
            queue: Arc::default(),
            root_generation: Arc::default(),
            session: Default::default(),
        }
    }
}

impl FlycheckState {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn has_pending_checks(&self) -> bool {
        !self.queue.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// A save and its file notifications can arrive in either order, more than once.
    pub fn mark_saved_for_check(&self, file: &Path) -> bool {
        if self.mark_changed_for_check(file) {
            return true;
        }
        // An explicit save can clear diagnostics caused by another file or a
        // changed build environment. Never interrupt the check still handling this save.
        let uri = crate::lsp::protocol::path_to_uri(&file.to_string_lossy());
        let diagnosed = self.latest_diagnostics.lock().unwrap().contains_key(&uri);
        diagnosed && !self.queue.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|check| file.starts_with(&check.root))
    }

    /// Whether a watched-file event for `file` starts a check: when its text on disk is not the one last checked
    /// (a checkout or a pull, reloaded into the buffer or not), never again for a text a save already checked (the
    /// event of that save, even once the buffer is edited again).
    pub fn mark_changed_for_check(&self, file: &Path) -> bool {
        let file = ridx_format::canonicalize_best_effort(file);
        let hash = Self::disk_hash(&file);
        let mut checked = self.checked_sources.lock().unwrap_or_else(|e| e.into_inner());
        checked.insert(file, hash) != Some(hash)
    }

    fn disk_hash(file: &Path) -> u64 {
        std::fs::read(file).map_or(0, |b| ridx_format::normalized_source_hash(&b))
    }

    pub fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn get_latest_diagnostics(&self, uri: &str) -> Vec<Value> {
        self.latest_diagnostics.lock().unwrap().get(uri).map(|c| c.items.clone()).unwrap_or_default()
    }

    pub fn get_diagnostic_baseline(&self, uri: &str) -> Option<String> {
        self.latest_diagnostics.lock().unwrap().get(uri).and_then(|c| c.baseline.clone())
    }

    pub fn set_latest_diagnostics(&self, uri: &str, diags: Vec<Value>) {
        self.set_latest_diagnostics_with_baseline(uri, diags, None);
    }

    pub fn set_latest_diagnostics_with_baseline(&self, uri: &str, diags: Vec<Value>, baseline: Option<String>) {
        let mut guard = self.latest_diagnostics.lock().unwrap();
        if diags.is_empty() {
            guard.remove(uri);
        } else {
            let base = baseline.or_else(|| std::fs::read_to_string(super::compiler_merge::check_path(uri)).ok());
            guard.insert(uri.to_string(), CachedDiagnostic { items: diags, baseline: base });
        }
    }

    pub fn mark_published(&self, uri: &str) {
        self.active_diagnostic_uris.lock().unwrap().insert(uri.to_string());
    }

    pub fn clear_published(&self, uri: &str) -> bool {
        self.active_diagnostic_uris.lock().unwrap().remove(uri)
    }

    pub fn has_active_diagnostics(&self, uri: &str) -> bool {
        self.active_diagnostic_uris.lock().unwrap().contains(uri)
    }

    pub fn set_notifier<F: Fn(u64, Value) + Send + Sync + 'static>(&self, notifier: F) {
        let mut guard = self.notifier.lock().unwrap();
        *guard = Some(Box::new(notifier));
    }

    pub fn cancel(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        for check in queue.drain(..) {
            check.latest.store(0, Ordering::SeqCst);
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut guard = self.running_child.lock().unwrap();
        if let Some((_gen, mut child)) = guard.take() {
            kill_child_process_tree(&mut child);
            let _ = child.wait();
        }
    }

    pub fn shutdown(&self) {
        self.cancel();
        let handle = self.worker_handle.lock().unwrap().take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }

    /// Synchronous runner reserved exclusively for direct unit and integration tests.
    /// Emits raw compiler messages directly to the test writer without overlay reconciliation.
    /// Production LSP workflows exclusively use `trigger_check`, routing through
    /// `InternalDiagnostic` and `publish_reconciled_diagnostics`.
    pub fn run_check<W: std::io::Write>(&self, workspace_root: &Path, writer: &mut W) -> std::io::Result<usize> {
        self.cancel();
        let my_gen = self.generation.load(Ordering::SeqCst);
        let running_child = Arc::clone(&self.running_child);
        let published_uris = Arc::clone(&self.published_uris);
        let generation = Arc::clone(&self.generation);

        run_check_internal(workspace_root, my_gen, &generation, &running_child, &published_uris, &self.latest_diagnostics, |_gen, notif| {
            super::super::protocol::send_response(writer, &notif)
        })
    }
}

/// Whether `path` was written after `since`, or is gone.
pub(crate) fn modified_since(path: &Path, since: std::time::SystemTime) -> bool {
    std::fs::metadata(path).and_then(|m| m.modified()).map_or(true, |t| t > since)
}

fn run_check_internal<F>(
    workspace_root: &Path,
    my_gen: u64,
    generation: &Arc<AtomicU64>,
    running_child: &Arc<Mutex<Option<(u64, Child)>>>,
    published_uris: &Arc<Mutex<HashMap<PathBuf, HashSet<String>>>>,
    latest_diagnostics: &Arc<Mutex<HashMap<String, CachedDiagnostic>>>,
    mut emit_notif: F,
) -> std::io::Result<usize>
where
    F: FnMut(u64, Value) -> std::io::Result<()>,
{
    if generation.load(Ordering::SeqCst) != my_gen {
        return Ok(0);
    }

    // Given up when this check is cancelled or a newer one replaces it.
    let Some(turn) = crate::indexer::low_memory::Turn::wait_while(|| generation.load(Ordering::SeqCst) == my_gen) else { return Ok(0) };

    let cargo_bin = workspace_root.parent().map(|p| p.join("bin").join("cargo")).filter(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("cargo"));
    let mut cmd = Command::new(cargo_bin);
    cmd.args(["check", "--message-format=json", "--workspace", "--all-targets"]);
    cmd.args(crate::indexer::low_memory::job_args()).envs(turn.envs());
    cmd.current_dir(workspace_root);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    // Use isolated target directory to prevent lock contention and fingerprint invalidation
    let target_dir = workspace_root.join("target").join("ridx-flycheck");
    cmd.env("CARGO_BUILD_BUILD_DIR", &target_dir);
    cmd.env("CARGO_TARGET_DIR", target_dir);

    // Only use the indexing driver for diagnostics on explicit opt-in.
    if std::env::var("RIDX_FLYCHECK_DRIVER").is_ok_and(|v| v == "1") {
        if let Some(driver) = find_ridx_driver(workspace_root) {
            // The driver loads its toolchain's compiler libraries and needs that toolchain's cargo check, as in
            // the index build (indexer/builder.rs).
            cmd.env("RUSTC_WRAPPER", driver).env("RUSTC_BOOTSTRAP", "1");
            if let Some(ld) = crate::indexer::cargo::compute_sysroot_ld_path() {
                for var in crate::indexer::cargo::library_path_vars() {
                    cmd.env(var, &ld);
                }
            }
            if let (None, Some(tc)) = (std::env::var_os("RUSTUP_TOOLCHAIN"), crate::indexer::cargo::driver_toolchain()) {
                cmd.env("RUSTUP_TOOLCHAIN", tc);
            }
        }
    } else {
        crate::large_check::configure(&mut cmd, workspace_root);
    }

    let started = std::time::SystemTime::now();
    let mut child = cmd.spawn()?;
    let Some(stdout) = child.stdout.take() else {
        return Ok(0);
    };

    {
        let mut guard = running_child.lock().unwrap();
        // Only explicit cancellation interrupts a child that already started.
        if generation.load(Ordering::SeqCst) == 0 {
            kill_child_process_tree(&mut child);
            let _ = child.wait();
            return Ok(0);
        }
        *guard = Some((my_gen, child));
    }

    let reader = BufReader::new(stdout);
    // Each diagnostic once, with the targets reporting it, and the files each workspace target compiled: one a target
    // compiling the file does not report says which targets it holds in (issue #17).
    let mut by_target = super::diag_targets::ByTarget::default();
    let canonical_root = ridx_format::canonicalize_best_effort(workspace_root);

    for line_res in reader.lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => break,
        };
        // Drain a superseded check through EOF so a full stdout pipe cannot block it.
        if generation.load(Ordering::SeqCst) != my_gen {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(&line) else { continue };
        let target = super::diag_targets::Target::of_cargo(&val["target"]);
        match val.get("reason").and_then(|r| r.as_str()) {
            Some("compiler-message") => {
                if let Some((path, diag)) = val.get("message").and_then(|m| super::compiler_message::parse_compiler_message_at(m, workspace_root)) {
                    by_target.add(target.as_ref(), path, diag);
                }
            }
            Some("compiler-artifact") => {
                if let Some(t) = target.filter(|t| t.root.starts_with(&canonical_root)) {
                    let artifacts = val["filenames"].as_array().into_iter().flatten().filter_map(Value::as_str);
                    let sources = artifacts.filter(|f| f.ends_with(".rmeta")).find_map(|f| super::diag_targets::dep_info_sources(Path::new(f), workspace_root));
                    by_target.compiled(&t, sources.into_iter().flatten());
                }
            }
            _ => {}
        }
    }
    let mut file_diagnostics: HashMap<String, Vec<Value>> = by_target.finish().into_iter().map(|(path, diags)| (crate::lsp::uri_windows::raw_file_uri(&path), diags)).collect();

    // Wait on child if it belongs to our generation; put back if a newer one was installed
    {
        let mut guard = running_child.lock().unwrap();
        if let Some((gen, mut c)) = guard.take() {
            if gen == my_gen {
                let _ = c.wait();
            } else {
                *guard = Some((gen, c));
            }
        }
    }
    drop(turn);

    // If cancelled or superseded during run, do not publish or clear anything
    if generation.load(Ordering::SeqCst) != my_gen {
        return Ok(0);
    }
    // The text each file's diagnostics describe. A file saved again, reverted (`git checkout`) or removed while the
    // check ran gets none: the text they describe is gone and the one on disk was not checked. The text is read
    // before the time is compared, so a write after the read shows in the time too.
    let mut baselines: HashMap<String, String> = HashMap::new();
    file_diagnostics.retain(|uri, _| {
        let path = super::compiler_merge::check_path(uri);
        let Ok(text) = std::fs::read_to_string(&path) else { return false };
        if modified_since(&path, started) {
            return false;
        }
        baselines.insert(uri.clone(), text);
        true
    });
    crate::lsp::logger::log_verbose(&format!("flycheck {my_gen}: diagnostics for {} file(s)", file_diagnostics.len()));

    let mut published_guard = published_uris.lock().unwrap();
    let prev_published = published_guard.get(workspace_root).cloned().unwrap_or_default();
    let mut current_uris = HashSet::new();

    // 1. Publish new / updated diagnostics
    for (uri, diags) in &file_diagnostics {
        if generation.load(Ordering::SeqCst) != my_gen {
            return Ok(0);
        }
        current_uris.insert(uri.clone());
        // Known as published before it goes out: a check cancelled halfway leaves it to the next one to clear (review
        // of 11310378: a warning of a cancelled batch stayed for good).
        published_guard.entry(workspace_root.to_path_buf()).or_default().insert(uri.clone());
        let notif = json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": { "uri": uri, "diagnostics": diags, "baseline": baselines.get(uri) }
        });
        emit_notif(my_gen, notif)?;
    }

    // 2. Clear previously published URIs for THIS root that now have 0 errors
    for old_uri in &prev_published {
        if generation.load(Ordering::SeqCst) != my_gen {
            return Ok(0);
        }
        if !current_uris.contains(old_uri) {
            let clear_notif = json!({
                "jsonrpc": "2.0",
                "method": "textDocument/publishDiagnostics",
                "params": { "uri": old_uri, "diagnostics": [] }
            });
            emit_notif(my_gen, clear_notif)?;
        }
    }

    if generation.load(Ordering::SeqCst) == my_gen {
        // A URI cleared stays known until the server takes its clear (`clear_delivered`): one dropped as stale (a newer
        // check of the root started first) is cleared again by the next check (review of 503071cb).
        published_guard.insert(workspace_root.to_path_buf(), current_uris.union(&prev_published).cloned().collect());
        let mut latest_guard = latest_diagnostics.lock().unwrap();
        for (uri, diags) in &file_diagnostics {
            latest_guard.insert(uri.clone(), CachedDiagnostic { items: diags.clone(), baseline: baselines.remove(uri) });
        }
        for old_uri in &prev_published {
            if !current_uris.contains(old_uri) {
                latest_guard.remove(old_uri);
            }
        }
    }
    let total_diags = file_diagnostics.values().map(|d| d.len()).sum();
    Ok(total_diags)
}
