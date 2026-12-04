/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The compiler's diagnostics of the buffers a session index compiled (`indexer::session`): an error typed and never
//! saved is reported, in the buffer's coordinates (prod-code, m=20120). They are kept for the buffers only, each with
//! the text compiled, and stand in for the check of the saved files (`flycheck`) for those buffers while a session has
//! them; every other file keeps the check's (review of 710381e0: what a closed file's text and inputs were could not be
//! told for sure).

use super::compiler_message::parse_compiler_message_at;
use crate::indexer::session_report::CompilerReport;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A buffer's diagnostics from a session, and the text they were reported on.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionFile {
    pub diagnostics: Vec<Value>,
    pub text: String,
}

type Roots = HashMap<PathBuf, HashMap<PathBuf, SessionFile>>;
type Outcomes = HashMap<PathBuf, HashMap<PathBuf, Outcome>>;

/// What a session's compile of a buffer gave, for the text compiled: its diagnostics (`None`), or why it gave none,
/// which an empty list would hide (prod-code, m=20178): `notChecked` (no unit owning it checked it to the end, a proc
/// macro that panicked), `pathsUntold` (a unit owning it remaps paths or reads an `@file`), `notInAnyCrate` (no unit
/// compiled includes it, a new file nothing declares: prod-code, m=20181).
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub text: String,
    pub unavailable: Option<&'static str>,
}

/// Per root whose session index answers, its buffers (canonical) with their diagnostics and the outcome of each buffer
/// compiled; and the URI each file's diagnostics were last published under, to clear them under that one.
#[derive(Default)]
pub struct SessionDiagnostics {
    roots: Mutex<Roots>,
    outcomes: Mutex<Outcomes>,
    published: Mutex<HashMap<PathBuf, std::collections::BTreeSet<String>>>,
}

/// The root and the session's diagnostics of `file` (canonical) in `roots`: from the innermost root whose session has
/// the file.
fn of_in<'a>(roots: &'a Roots, file: &Path) -> Option<(&'a PathBuf, &'a SessionFile)> {
    roots.iter().filter(|(r, files)| file.starts_with(r) && files.contains_key(file)).max_by_key(|(r, _)| r.as_os_str().len()).map(|(r, files)| (r, &files[file]))
}

/// The root and outcome answering for `file` (canonical) in `outcomes`: of the innermost root whose session compiled it.
fn outcome_of<'a>(outcomes: &'a Outcomes, file: &Path) -> Option<(&'a PathBuf, &'a Outcome)> {
    outcomes.iter().filter(|(r, o)| file.starts_with(r) && o.contains_key(file)).max_by_key(|(r, _)| r.as_os_str().len()).map(|(r, o)| (r, &o[file]))
}

/// Whether what a client is sent of a file changes from `before` to `after` (the session's result for it and the root
/// giving it, if any): other diagnostics, or the same ones on another text, which places them elsewhere in the buffer;
/// with the check having diagnostics of the file (`has_check`), any other result or root (reviews of 68375e6e,
/// 46ce96f2 and 710381e0); a result coming or going matters when it has diagnostics or the check has some.
fn differs(before: Option<(&PathBuf, &SessionFile)>, after: Option<(&PathBuf, &SessionFile)>, has_check: bool) -> bool {
    match (before, after) {
        (Some((br, b)), Some((ar, a))) => b.diagnostics != a.diagnostics || ((b.text != a.text || br != ar) && (has_check || !a.diagnostics.is_empty())),
        (Some((_, x)), None) | (None, Some((_, x))) => !x.diagnostics.is_empty() || has_check,
        (None, None) => false,
    }
}

impl SessionDiagnostics {
    /// Applies `change` to the roots and returns the files of `keys` whose result changes.
    fn change(&self, keys: HashSet<PathBuf>, has_check: &dyn Fn(&Path) -> bool, change: impl FnOnce(&mut Roots)) -> Vec<PathBuf> {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let before: Vec<(PathBuf, Option<(PathBuf, SessionFile)>)> =
            keys.into_iter().map(|k| (of_in(&roots, &k).map(|(r, f)| (r.clone(), f.clone())), k)).map(|(b, k)| (k, b)).collect();
        change(&mut roots);
        let mut out: Vec<PathBuf> = before.into_iter().filter(|(k, b)| differs(b.as_ref().map(|(r, f)| (r, f)), of_in(&roots, k), has_check(k))).map(|(k, _)| k).collect();
        out.sort();
        out
    }

    /// The session of `root` now answers with `files`: returns the files whose result changes.
    pub fn replace(&self, root: &Path, files: HashMap<PathBuf, SessionFile>, has_check: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
        let old: HashSet<PathBuf> = self.roots.lock().unwrap_or_else(|e| e.into_inner()).get(root).map(|f| f.keys().cloned().collect()).unwrap_or_default();
        let keys = old.into_iter().chain(files.keys().cloned()).collect();
        self.change(keys, has_check, |roots| {
            roots.insert(root.to_path_buf(), files);
        })
    }

    /// Applies `change` to the outcomes and returns the files whose outcome answering for them (`outcome_root`), or the
    /// root giving it, changes: what is answered for them follows it, an `unlinked-file` hint in place of an enclosing
    /// root's result (review of d6df3ce0: only a change of the files' results was published).
    fn change_outcomes(&self, change: impl FnOnce(&mut Outcomes)) -> Vec<PathBuf> {
        let mut outcomes = self.outcomes.lock().unwrap_or_else(|e| e.into_inner());
        let files = |o: &Outcomes| o.values().flat_map(|f| f.keys().cloned()).collect::<HashSet<PathBuf>>();
        let before: HashMap<PathBuf, (PathBuf, Outcome)> =
            files(&outcomes).into_iter().filter_map(|k| outcome_of(&outcomes, &k).map(|(r, o)| (r.clone(), o.clone())).map(|v| (k, v))).collect();
        change(&mut outcomes);
        let keys: HashSet<PathBuf> = files(&outcomes).into_iter().chain(before.keys().cloned()).collect();
        let mut out: Vec<PathBuf> = keys.into_iter().filter(|k| before.get(k).map(|(r, o)| (r, o)) != outcome_of(&outcomes, k)).collect();
        out.sort();
        out
    }

    /// The outcomes of the buffers the session of `root` now answering compiled: returns the files whose outcome
    /// answering for them changes.
    pub fn set_outcomes(&self, root: &Path, outcomes: HashMap<PathBuf, Outcome>) -> Vec<PathBuf> {
        self.change_outcomes(|o| {
            o.insert(root.to_path_buf(), outcomes);
        })
    }

    /// The outcome of the compile of buffer `file` (canonical) by the session of `root` exactly: a session of an
    /// enclosing workspace compiled it with other cfgs and dependencies (review of 7501440b).
    pub fn outcome_in(&self, root: &Path, file: &Path) -> Option<Outcome> {
        self.outcomes.lock().unwrap_or_else(|e| e.into_inner()).get(root).and_then(|o| o.get(file)).cloned()
    }

    /// The innermost root whose session compiled buffer `file` (canonical), with its outcome, and that root's result
    /// for the file: what is answered for it comes from the root whose outcome admits it (review of 43ac9527: an
    /// enclosing root's clean result was answered for an inner root's `notInAnyCrate`).
    pub fn outcome_root(&self, file: &Path) -> Option<(Outcome, Option<SessionFile>)> {
        let outcomes = self.outcomes.lock().unwrap_or_else(|e| e.into_inner());
        let (root, out) = outcome_of(&outcomes, file).map(|(r, o)| (r.clone(), o.clone()))?;
        drop(outcomes);
        let entry = self.roots.lock().unwrap_or_else(|e| e.into_inner()).get(&root).and_then(|files| files.get(file)).cloned();
        Some((out, entry))
    }

    /// The outcome of the compile of buffer `file` (canonical), from the innermost root whose session compiled it.
    pub fn outcome(&self, file: &Path) -> Option<Outcome> {
        outcome_of(&self.outcomes.lock().unwrap_or_else(|e| e.into_inner()), file).map(|(_, o)| o.clone())
    }

    /// The session of `root` no longer answers: returns the files whose result or outcome changes, back to the check's.
    pub fn clear(&self, root: &Path, has_check: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
        let mut out = self.change_outcomes(|o| {
            o.remove(root);
        });
        let keys = self.roots.lock().unwrap_or_else(|e| e.into_inner()).get(root).map(|f| f.keys().cloned().collect()).unwrap_or_default();
        out.extend(self.change(keys, has_check, |roots| {
            roots.remove(root);
        }));
        out.sort();
        out.dedup();
        out
    }

    /// Drops the results of the files `keep` does not keep: a buffer closed is a file as saved, which the check speaks
    /// for, also while a session of the root's other buffers answers or a build of it is in flight (review of
    /// fb2bed09). Returns the files whose result changes.
    pub fn keep_only(&self, keep: &dyn Fn(&Path) -> bool, has_check: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
        let mut out = self.change_outcomes(|o| o.values_mut().for_each(|o| o.retain(|p, _| keep(p))));
        let gone: HashSet<PathBuf> = self.roots.lock().unwrap_or_else(|e| e.into_inner()).values().flat_map(|f| f.keys()).filter(|p| !keep(p)).cloned().collect();
        if !gone.is_empty() {
            let drop = gone.clone();
            out.extend(self.change(gone, has_check, |roots| roots.values_mut().for_each(|files| files.retain(|p, _| !drop.contains(p)))));
        }
        out.sort();
        out.dedup();
        out
    }

    /// The roots with a session's diagnostics.
    pub fn roots(&self) -> Vec<PathBuf> {
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect()
    }

    /// The session's diagnostics of `file` (canonical), from the innermost root whose session has the file.
    pub fn of(&self, file: &Path) -> Option<SessionFile> {
        of_in(&self.roots.lock().unwrap_or_else(|e| e.into_inner()), file).map(|(_, f)| f.clone())
    }

    /// What the session says of `file`, for a cache of what was computed from it (`workspace_diag`): its result, and the
    /// outcome answering for it with that outcome's root, which alone may change the answer (review of c3bd7441: an
    /// inner root's `notInAnyCrate` left an alias's cached error).
    pub fn stamp(&self, file: &Path) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.of(file).map(|f| (serde_json::to_string(&f.diagnostics).unwrap_or_default(), f.text)).hash(&mut h);
        outcome_of(&self.outcomes.lock().unwrap_or_else(|e| e.into_inner()), file).map(|(r, o)| (r.clone(), o.text.clone(), o.unavailable)).hash(&mut h);
        h.finish()
    }

    /// The URIs something of `file` is still published under (`active` says which still show something), in order; the
    /// others are forgotten (review of 68375e6e: a cleared alias was used again after it was gone).
    fn published_uris(&self, file: &Path, active: &dyn Fn(&str) -> bool) -> Vec<String> {
        let mut published = self.published.lock().unwrap_or_else(|e| e.into_inner());
        let Some(uris) = published.get_mut(file) else { return Vec::new() };
        uris.retain(|u| active(u));
        uris.iter().cloned().collect()
    }

    /// `file`'s diagnostics are out under `uri` (`active`), or no longer: every URI of the file still showing something
    /// is kept, not only the last (review of c7b4013f: two aliases closed in turn lost the first).
    fn record_published(&self, file: &Path, uri: &str, active: bool) {
        let mut published = self.published.lock().unwrap_or_else(|e| e.into_inner());
        let uris = published.entry(file.to_path_buf()).or_default();
        if active {
            uris.insert(uri.to_string());
        } else {
            uris.remove(uri);
        }
    }
}

/// Publishes `file` under `target` (with `version`, an open buffer's) and clears it under every other URI something of
/// it is still published under: the one place a file's publication moves, whatever moves it (reviews of 88fe53d0,
/// 2810515d and c7b4013f). Only URIs known to be this file's are cleared, never a key the check names it by, which may
/// be another file's URI (`a%20b.rs`).
fn publish_under<W: Write>(
    file: &Path,
    target: &str,
    version: Option<i32>,
    lifecycle: &crate::lsp::lifecycle::LifecycleManager,
    ov: &crate::overlay::OverlayManager,
    writer: &mut W,
) -> std::io::Result<()> {
    let fc = &lifecycle.flycheck;
    super::reconcile::publish_reconciled_diagnostics(target, version, ov, fc, writer)?;
    for other in fc.session.published_uris(file, &|u| fc.has_active_diagnostics(u)).into_iter().filter(|u| u != target) {
        if fc.clear_published(&other) {
            let clear = json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": { "uri": other, "diagnostics": [] } });
            crate::lsp::protocol::send_response(writer, &clear)?;
        }
        fc.session.record_published(file, &other, false);
    }
    fc.session.record_published(file, target, fc.has_active_diagnostics(target));
    Ok(())
}

/// The URI to publish closed `file` under: one something of it is still published under, else its own.
fn closed_target(file: &Path, fc: &super::flycheck::FlycheckState) -> String {
    fc.session.published_uris(file, &|u| fc.has_active_diagnostics(u)).into_iter().next().unwrap_or_else(|| crate::lsp::protocol::path_to_uri(&file.to_string_lossy()))
}

/// Whether the check of the saved files has diagnostics of `file`, under the URI it names files by.
pub fn check_has(flycheck: &super::flycheck::FlycheckState, file: &Path) -> bool {
    !flycheck.get_latest_diagnostics(&super::compiler_merge::check_key(file)).is_empty()
}

/// The buffers of a session of `root`, from the compiler's `report` and the `buffers` compiled (path and text): each
/// one every unit owning it checked to the end, with its diagnostics or none, and each one it reported on although a
/// unit stopped before the end (a parse error), with what it reported. A buffer owned by a unit whose paths cannot be
/// told gets nothing (review of fb2bed09); diagnostics of other files are left to the check.
pub fn session_files(root: &Path, report: &CompilerReport, buffers: &[(PathBuf, String)]) -> HashMap<PathBuf, SessionFile> {
    let buffers: HashMap<PathBuf, &String> = buffers.iter().map(|(p, t)| (ridx_format::canonicalize_best_effort(p), t)).filter(|(p, _)| !report.untold.contains(p)).collect();
    let mut files: HashMap<PathBuf, SessionFile> = HashMap::new();
    for (path, text) in &buffers {
        if report.checked.contains(path) && !report.unchecked.contains(path) {
            files.insert(path.clone(), SessionFile { diagnostics: Vec::new(), text: (*text).clone() });
        }
    }
    // A file two units compile (a library and its unit tests) reports its error twice; it is one. One that a unit
    // compiling the file does not report (`dead_code` of what only another binary uses) names the units' targets that
    // do (issue #17).
    // With nothing reported there is nothing to name, and no manifest to read.
    let targets: Vec<Option<super::diag_targets::Target>> =
        if report.messages.is_empty() { Vec::new() } else { report.units.iter().map(super::diag_targets::Target::of_unit).collect() };
    let mut by_target = super::diag_targets::ByTarget::default();
    for (unit, target) in report.units.iter().zip(&targets) {
        if let Some(target) = target {
            by_target.compiled(target, unit.sources.iter().flatten().cloned());
        }
    }
    for (i, m) in report.messages.iter().enumerate() {
        let Some((path, diag)) = parse_compiler_message_at(m, root) else { continue };
        if buffers.contains_key(&path) {
            let target = report.message_units.get(i).copied().flatten().and_then(|u| targets.get(u)).and_then(Option::as_ref);
            by_target.add(target, path, diag);
        }
    }
    for (path, diagnostics) in by_target.finish() {
        if let Some(text) = buffers.get(&path) {
            files.entry(path).or_insert_with(|| SessionFile { diagnostics: Vec::new(), text: (*text).clone() }).diagnostics.extend(diagnostics);
        }
    }
    files
}

#[path = "session_outcome.rs"]
mod outcome;
pub use outcome::{readiness, session_outcomes, unlinked_hint, Readiness, UNLINKED};

/// Publishes what the check of the saved files reported on the file its key `check_key` names (`file://` and the path
/// as it is, not a URI to decode: a file may be named `a%20b.rs`, review of 2810515d) under the URI the client knows
/// the file by: its open buffer's, else one something of it is still published under, else the file's own.
pub fn publish_check<W: Write>(check_key: &str, lifecycle: &crate::lsp::lifecycle::LifecycleManager, ov: &crate::overlay::OverlayManager, writer: &mut W) -> std::io::Result<()> {
    let file = ridx_format::canonicalize_best_effort(&super::compiler_merge::check_path(check_key));
    let open = ov
        .open_file_paths()
        .into_iter()
        .find_map(|k| (ridx_format::canonicalize_best_effort(Path::new(&k)) == file).then(|| ov.get(&k).map(|o| (o.uri.clone(), o.version))).flatten());
    let (target, version) = match open {
        Some((uri, version)) => (uri, Some(version)),
        None => (closed_target(&file, &lifecycle.flycheck), None),
    };
    publish_under(&file, &target, version, lifecycle, ov, writer)
}

/// The buffer `uri` (`file`) was closed: it is the file as saved again, which the check of the saved files speaks for
/// (review of fb2bed09). The session's result of it goes, and the document is published again whatever changed: what
/// its buffer alone had (an unbalanced brace typed) goes too (review of d4541e29).
pub fn on_close<W: Write>(uri: &str, file: &str, lifecycle: &crate::lsp::lifecycle::LifecycleManager, ov: &crate::overlay::OverlayManager, writer: &mut W) -> std::io::Result<()> {
    let closed = ridx_format::canonicalize_best_effort(Path::new(file));
    let fc = &lifecycle.flycheck;
    fc.session.keep_only(&|p| p != closed, &|p| check_has(fc, p));
    if lifecycle.is_shutdown() {
        return Ok(());
    }
    if lifecycle.client_pull_diagnostics() {
        return publish_session_files(std::slice::from_ref(&closed), lifecycle, ov, writer);
    }
    publish_under(&closed, uri, None, lifecycle, ov, writer)
}

/// Sends the diagnostics of `files` again after a session changed them: pushed, each under the URI of its open buffer
/// with its version, else the URI something of it is still published under, else the file's; or for a client that
/// pulls, a refresh when it takes one.
pub fn publish_session_files<W: Write>(
    files: &[PathBuf],
    lifecycle: &crate::lsp::lifecycle::LifecycleManager,
    ov: &crate::overlay::OverlayManager,
    writer: &mut W,
) -> std::io::Result<()> {
    if files.is_empty() || lifecycle.is_shutdown() {
        return Ok(());
    }
    if lifecycle.client_pull_diagnostics() {
        if lifecycle.client_refresh_diagnostics() {
            if let Some(id) = lifecycle.diag_refresh.request(|| lifecycle.next_refresh_id()) {
                crate::lsp::protocol::send_response(writer, &crate::lsp::diag_refresh::message(id))?;
            }
        }
        return Ok(());
    }
    let open: Vec<(PathBuf, String, i32)> =
        ov.open_file_paths().into_iter().filter_map(|key| ov.get(&key).map(|o| (ridx_format::canonicalize_best_effort(Path::new(&key)), o.uri.clone(), o.version))).collect();
    for file in files {
        let (uri, version) = match open.iter().find(|(p, _, _)| p == file) {
            Some((_, uri, version)) => (uri.clone(), Some(*version)),
            // A URI something is still out under, else the file's own (review of 46ce96f2: an alias cleared by another
            // path was used again).
            None => (closed_target(file, &lifecycle.flycheck), None),
        };
        publish_under(file, &uri, version, lifecycle, ov, writer)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "session_diag_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "session_ready_tests.rs"]
mod ready_tests;
