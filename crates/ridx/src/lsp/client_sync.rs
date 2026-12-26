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
use crate::lsp::{fresh, protocol, refusal, reindex, LifecycleManager, MultiRootWorkspace};
use crate::overlay::OverlayManager;
use reindex::Reindexer;

#[derive(Default)]
pub(super) struct Reporting {
    requested: bool,
    started: bool,
    sent: Option<(bool, Option<String>)>,
}

impl Gate {
    /// `initialize` was accepted: its folders, and the root of the current directory the server took when it named
    /// none, are the roots of the session (review of 8a28e8ff: a rejected `initialize` added its folders, and the
    /// current directory's root was none).
    pub fn initialized(&mut self, msg: &Value, reindex: &Reindexer) {
        self.reporting.requested = msg["params"]["capabilities"]["experimental"]["serverStatusNotification"] == true;
        self.folders.add_initialize(msg);
        let known = self.folders.roots();
        for root in reindex.queued_roots() {
            let root = ridx_format::canonicalize_best_effort(&root);
            if !known.contains(&root) {
                self.folders.add_root(&root);
            }
        }
    }

    pub(crate) fn start_reporting<W: Write>(&mut self, writer: &mut W, lc: &mut LifecycleManager, mr: &mut MultiRootWorkspace, ov: &mut OverlayManager) -> io::Result<()> {
        if self.reporting.requested && !self.reporting.started {
            // Another process can publish the first index between the two handshake messages.
            if any_unloaded_root(self, mr, &lc.reindex) {
                refresh(self, writer, lc, mr, ov)?;
            }
            self.reporting.started = true;
        }
        Ok(())
    }

    pub(crate) fn report_status<W: Write>(&mut self, writer: &mut W, lc: &LifecycleManager, mr: &MultiRootWorkspace, session: &SessionIndexer) -> io::Result<()> {
        if !self.reporting.started || lc.is_shutdown() {
            return Ok(());
        }
        let re = &lc.reindex;
        let mut idle = !mr.is_empty() && !re.receiving_changes(None) && re.queued_roots().is_empty() && !lc.flycheck.has_pending_checks();
        let mut error = None;
        let mut roots = self.folders.roots();
        roots.extend(re.roots());
        roots.extend(mr.roots().map(Path::to_path_buf));
        roots.sort();
        roots.dedup();
        for root in roots {
            let (running, failed) = re.status_of(&root);
            let (editing, edit_failure) = session.activity(&root);
            if let Some(why) = failed.or(edit_failure) {
                error = Some(why);
                idle = false;
                break;
            }
            // A finished worker can still have an unopened result on its way to the loop.
            idle &= !running && !re.brings_index(&root) && !re.pending_of(&root) && !editing && mr.roots().any(|r| r == root);
        }
        let state = (idle, error);
        if self.reporting.sent.as_ref() != Some(&state) {
            let health = if state.1.is_some() { "error" } else { "ok" };
            let params = json!({"health":health, "quiescent":idle, "message":state.1});
            protocol::send_response(writer, &json!({"jsonrpc":"2.0","method":"experimental/serverStatus","params":params}))?;
            self.reporting.sent = Some(state);
        }
        Ok(())
    }
}

/// Whether a root of the session has no index loaded: a loaded outer workspace does not stand for a nested one, and a
/// workspace-wide request (`workspace/symbol`) names no document (ocr reviews of the #51 fix).
pub(super) fn any_unloaded_root(gate: &Gate, mr: &MultiRootWorkspace, reindex: &Reindexer) -> bool {
    let loaded: HashSet<PathBuf> = mr.roots().map(Path::to_path_buf).collect();
    gate.folders.roots().into_iter().chain(reindex.roots()).any(|root| !loaded.contains(&root))
}

/// Whether `file`'s root is being indexed for the first time this session and no loaded index holds the file.
pub(crate) fn first_index_of(file: &str, mr: &MultiRootWorkspace, reindex: &Reindexer) -> bool {
    if file.is_empty() {
        return refusal::first_of_all(mr, reindex).is_some();
    }
    let file = ridx_format::canonicalize_best_effort(Path::new(file));
    let held = mr.all_workspaces().filter_map(|ws| ws.workspace_root()).any(|r| file.starts_with(ridx_format::canonicalize_best_effort(r)));
    !held && reindex.root_for(&file).is_some_and(|root| reindex.status_of(&root).0)
}

pub(super) fn waiting_for_file(file: &str, mr: &MultiRootWorkspace, ov: &OverlayManager, re: &Reindexer, session: &SessionIndexer) -> bool {
    if first_index_of(file, mr, re) {
        return true;
    }
    if ov.get(file).is_some() {
        return false;
    }
    let path = ridx_format::canonicalize_best_effort(Path::new(file));
    re.updating_file(&path) || mr.roots().any(|r| path.starts_with(r) && session.state_of(r).1 && session.activity(r).0)
}

#[derive(Debug, Eq, PartialEq)]
enum Change<'a> {
    Closing,
    Disk(&'a Path, PathBuf, u64),
}

/// A client can commit files without sending watched-file notifications. Only probe
/// a closed, indexed Rust source in the requesting workspace. No polling or second watcher.
fn stale_source<'a>(file: &str, mr: &'a MultiRootWorkspace, ov: &OverlayManager) -> Option<Change<'a>> {
    if ov.get(file).is_some() || !file.ends_with(".rs") {
        return None;
    }
    let path = ridx_format::canonicalize_best_effort(Path::new(file));
    let root = mr.roots().filter(|r| path.starts_with(r)).max_by_key(|r| r.as_os_str().len())?;
    if !reindex::is_checked_source(root, &path) || reindex::is_cached_source(&path) || !path.is_file() {
        return None;
    }
    let indexed = mr.source_hash_for_file(file)?;
    let bytes = std::fs::read(&path).ok()?;
    let disk = ridx_format::normalized_source_hash(&bytes);
    if mr.published_hash(root, file).unwrap_or(indexed) != disk {
        return Some(Change::Disk(root, path, disk));
    }
    (disk != indexed).then_some(Change::Closing)
}

pub(super) fn check_disk(msg: &mut Value, lc: &mut LifecycleManager, mr: &mut MultiRootWorkspace, ov: &OverlayManager) {
    let Some(method) = msg["method"].as_str().map(str::to_string) else { return };
    if !method.starts_with("textDocument/") || fresh::skips_first_index_wait(&method) || msg.get(fresh::FIRST_INDEX).is_some() {
        return;
    }
    let Some(uri) = msg["params"]["textDocument"]["uri"].as_str().filter(|uri| uri.starts_with("file:")) else { return };
    let file = protocol::uri_to_path(uri);
    let Some(change) = stale_source(&file, mr, ov) else { return };
    lc.conv.invalidate(&file);
    if let Change::Disk(root, path, hash) = change {
        lc.reindex.trigger_for_change(root, &path);
        if lc.flycheck.mark_changed_for_check(&path) && !lc.reindex.check_deferred(root) {
            lc.flycheck.trigger_check(root);
        }
        let root = root.to_owned();
        if crate::lsp::live_move::handles(&method) {
            mr.moves.disk_changed(&path, hash);
            mr.prepare_moves(ov);
        }
        if !mr.moves.answers(msg) {
            lc.reindex.flush_file(&root, &path);
        }
    }
    // The text alone tells these (prod-code, m=28935).
    let is_of_text = matches!(method.as_str(), "textDocument/documentSymbol" | "textDocument/foldingRange" | "textDocument/selectionRange");
    if fresh::wanted(msg).is_none() && !mr.moves.answers(msg) && !is_of_text {
        msg[fresh::FIRST_INDEX] = json!(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, MultiRootWorkspace) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut index = ridx_format::IndexWriter::new("sync", "0.1.0");
        for name in ["lib.rs", "target/out.rs"] {
            let file = root.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "fn old() {}\r\n").unwrap();
            let file = file.to_str().unwrap();
            index.get_or_insert_file(file);
            index.add_file_hash(file, ridx_format::normalized_source_hash(b"fn old() {}\n"));
        }
        index.write_to(&mut fs::File::create(root.join("sync.ridx")).unwrap()).unwrap();
        let mut mr = MultiRootWorkspace::new();
        assert!(mr.add_root(root));
        (dir, mr)
    }

    #[test]
    fn closed_file_fallback_respects_client_text_and_skips_outputs() {
        let (_dir, mut mr) = fixture();
        let root = mr.roots().next().unwrap().to_owned();
        let path = root.join("lib.rs");
        let file = path.to_str().unwrap();
        let mut ov = OverlayManager::new();
        assert!(stale_source(file, &mr, &ov).is_none());
        ov.open_document(&protocol::path_to_uri(file), file, 1, "fn old() {}\r\n".into());
        fs::write(file, "fn new() {}\n").unwrap();
        assert!(stale_source(file, &mr, &ov).is_none());
        ov.close_document(file);
        assert_eq!(stale_source(file, &mr, &ov), Some(Change::Disk(&root, path.clone(), ridx_format::normalized_source_hash(b"fn new() {}\n"))));
        let out = root.join("target/out.rs");
        fs::write(&out, "fn new() {}\n").unwrap();
        assert!(stale_source(out.to_str().unwrap(), &mr, &ov).is_none());
        let session = tempfile::tempdir().unwrap();
        let mut writer = ridx_format::IndexWriter::new("sync", "0.1.0");
        writer.get_or_insert_file(file);
        writer.add_file_hash(file, ridx_format::normalized_source_hash(b"fn new() {}\n"));
        writer.write_to(&mut fs::File::create(session.path().join("sync.ridx")).unwrap()).unwrap();
        mr.replace_with_session(&root, ridx_format::WorkspaceIndex::open(session.path()).unwrap()).unwrap();
        fs::write(file, "fn old() {}\n").unwrap();
        assert_eq!(stale_source(file, &mr, &ov), Some(Change::Closing));
    }

    #[test]
    fn server_status_waits_for_load_and_reports_failure() {
        let (_dir, mr) = fixture();
        let root = mr.roots().next().unwrap();
        let mut gate = Gate::default();
        gate.reporting.started = true;
        let lc = LifecycleManager::new();
        let session = SessionIndexer::default();
        let mut next = || {
            let mut bytes = Vec::new();
            gate.report_status(&mut bytes, &lc, &mr, &session).unwrap();
            let text = String::from_utf8(bytes).unwrap();
            text.split_once("\r\n\r\n").map(|(_, s)| serde_json::from_str::<Value>(s).unwrap()["params"].clone())
        };
        assert_eq!(next().unwrap()["quiescent"], true);
        lc.reindex.mark_running(root);
        assert_eq!(next().unwrap()["quiescent"], false);
        lc.reindex.mark_ended_with(root, ridx_format::WorkspaceIndex::open(root).unwrap());
        assert_eq!(next(), None);
        drop(lc.reindex.take_opened(&[root.to_path_buf()]));
        assert_eq!(next().unwrap()["quiescent"], true);
        lc.reindex.fail_for_test(root, "index failed");
        assert_eq!(next().unwrap(), json!({"health":"error","quiescent":false,"message":"index failed"}));
    }
}
