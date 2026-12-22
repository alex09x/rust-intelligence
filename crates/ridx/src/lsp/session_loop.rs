/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The server loop's side of session indexes (`session_index`): which messages change the edited buffers, when a
//! session index replaces the published one and back, and the directories of servers that ended.

use super::presentation::flycheck::FlycheckState;
use super::session_index::{SessionIndexer, Snapshot};
use std::path::{Path, PathBuf};

/// Notes a buffer opened, changed or closed for the session index of its workspace (review of ca0c1ec7: a close, or an
/// edited buffer opened again after a restart, went unnoticed).
pub(crate) fn note_edit(session: &SessionIndexer, msg: &serde_json::Value, mr: &super::MultiRootWorkspace, reindex: &super::reindex::Reindexer) {
    if !matches!(msg["method"].as_str(), Some("textDocument/didChange" | "textDocument/didOpen" | "textDocument/didClose")) {
        return;
    }
    let file = super::protocol::uri_to_path(msg["params"]["textDocument"]["uri"].as_str().unwrap_or(""));
    if let Some(root) = super::dispatch::workspace_root_of(mr, reindex, Path::new(&file)) {
        session.edited(&root);
    }
}

/// One turn of the server loop: a published index that changed (`finished` by this server's reindex, or by anyone)
/// replaces the session on it, roots with no edited buffer left go back to their published index, sessions due start,
/// and the ones built are loaded. Returns whether an index was replaced, for the client to fetch again; the files whose
/// compiler diagnostics a session changed (in `flycheck.session`) go to `touched`.
///
/// A root this server is reindexing (`reindexing`) keeps its session while its run goes on: a run publishes the
/// crates it compiled before it hands the rest to Cargo, and taking that index then reloaded it on the loop (every
/// request waited 0.9 s in a workspace of 644 crates). The run, once ended, brings it opened (`finished`).
pub(crate) fn step(
    session: &SessionIndexer,
    finished: &[PathBuf],
    reindexing: &dyn Fn(&Path) -> bool,
    mr: &mut super::MultiRootWorkspace,
    ov: &mut crate::overlay::OverlayManager,
    flycheck: &FlycheckState,
    touched: &mut Vec<PathBuf>,
) -> bool {
    let diags = &flycheck.session;
    let has_check = |p: &Path| super::presentation::session_diag::check_has(flycheck, p);
    let mut replaced = false;
    // A workspace folder removed takes its session with it (review of 2e1fcfb1: its diagnostics outlived it).
    // A root that had an index and has none any more was removed, also while its first session builds; a root with no
    // index yet (being indexed) is kept (review of 46ce96f2).
    let live: Vec<PathBuf> = mr.roots().map(Path::to_path_buf).collect();
    let removed = session.roots_removed(&live);
    session.forget_unless(|r| !removed.iter().any(|g| g == r));
    for root in diags.roots().into_iter().filter(|r| !live.contains(r)) {
        touched.extend(diags.clear(&root, &has_check));
    }
    let changed = session.published_changed().into_iter().filter(|r| !reindexing(r));
    for root in finished.iter().cloned().chain(changed) {
        // The session built next, on the new published index, reports again.
        touched.extend(diags.clear(&root, &has_check));
        if session.published_loaded(&root) {
            replaced |= back_to_published(mr, ov, &root);
        }
    }
    for root in session.start_due(|root| edited_buffers(ov, root, &|p| session.is_wanted(root, p))) {
        touched.extend(diags.clear(&root, &has_check));
        if session.retire(&root) {
            replaced |= back_to_published(mr, ov, &root);
        }
    }
    for mut built in session.take_built() {
        // A build of a buffer closed or opened again since is of a text no buffer holds: its index would answer for it,
        // with the buffer mapped against another (review of 88fe53d0). It goes, and the buffers open now are compiled.
        if !still_open(&built.buffers, ov) {
            let _ = std::fs::remove_dir_all(&built.dir);
            session.edited(&built.root);
            continue;
        }
        let Some(ws) = built.index.take().and_then(|ws| mr.replace_with_session(&built.root, ws)) else {
            let _ = std::fs::remove_dir_all(&built.dir);
            continue;
        };
        super::rebase_open_buffers(ws, ov);
        // The texts it compiled are its base, whatever the buffers hold now: one edited further during the build maps
        // through those edits (review of ca0c1ec7: the base stayed the saved text, under an index of the edited one).
        // Only a text the index records as compiled: a buffer whose crate stopped before analysis (a parse error) kept
        // the shard before, and its text stays uncompiled (review of 11310378: it read as covered).
        for b in &built.buffers {
            // And all the units holding the file agree: a library compiled from the buffer next to its unit tests kept
            // from before is not a compiled text (review of a21afbc0), as `rebase_open_buffers` holds too.
            let compiled = ws.units_agree_on_source(&b.key) && ws.source_hash_for_file(&b.key) == Some(ridx_format::normalized_source_hash(b.text.as_bytes()));
            if compiled && ov.get(&b.key).is_some_and(|o| o.instance == b.instance) {
                ov.advance_compiled_baseline(&b.key, b.text.clone());
            }
        }
        // Only buffers still open as they were: one closed while the build ran is the file as saved again, and one opened
        // again since is another buffer (reviews of fb2bed09 and d4541e29).
        let texts: Vec<(PathBuf, String)> =
            built.buffers.iter().filter(|b| ov.get(&b.key).is_some_and(|o| o.instance == b.instance)).map(|b| (b.path.clone(), b.text.clone())).collect();
        // With no build script or macro run, none of the compiler's: a derive expanded to nothing reports errors the code
        // does not have.
        let files = if crate::indexer::no_build::enabled() { Default::default() } else { super::presentation::session_diag::session_files(&built.root, &built.report, &texts) };
        // What each buffer's compile gave, a reason for none included: a request waiting for its diagnostics is answered
        // by it, never with an empty list standing for "clean" (prod-code, m=20178).
        // Both the outcomes and the results say which files change: an outcome alone may change what is answered (an
        // inner root's `notInAnyCrate` in place of an enclosing root's result, review of d6df3ce0).
        let mut changed = diags.set_outcomes(&built.root, super::presentation::session_diag::session_outcomes(&built.report, &texts, &files));
        changed.extend(diags.replace(&built.root, files, &has_check));
        changed.sort();
        changed.dedup();
        touched.extend(changed);
        session.loaded(&built.root, &built.dir, built.stamp);
        replaced = true;
    }
    replaced
}

/// Has `ridx index` build the libraries a session found gone (`target/ridx_cargo` deleted to free the disk): the
/// requests waiting for the session are served from the index that run publishes. Asked for once, even with a run going,
/// which may have looked before they were missed; again only after a run that failed. A run that ended well and left them
/// missing would do the same again.
pub(crate) fn restore_libraries(session: &SessionIndexer, reindex: &super::reindex::Reindexer) {
    session.restore_libraries(|root, asked| {
        let (running, error) = reindex.status_of(root);
        (asked && running) || ((!asked || error.is_some()) && reindex.run_again(root))
    });
}

/// Whether every buffer of `buffers` is still open as it was taken (the same opening).
fn still_open(buffers: &[Snapshot], ov: &crate::overlay::OverlayManager) -> bool {
    buffers.iter().all(|b| ov.get(&b.key).is_some_and(|o| o.instance == b.instance))
}

fn back_to_published(mr: &mut super::MultiRootWorkspace, ov: &mut crate::overlay::OverlayManager, root: &Path) -> bool {
    // The index a run opened for it, else the one kept while the session answered, brought up to date (a look at its
    // manifest when nothing changed), else one opened here.
    let started = std::time::Instant::now();
    let kept = mr.take_published(root);
    let (opened, how) = match (mr.take_ready(root), kept) {
        (Some(ws), _) => (Ok(ws), "the one its run opened"),
        (None, Some(mut ws)) => (ws.reload_manifest_if_modified().map(|_| ws).or_else(|_| ridx_format::WorkspaceIndex::open(root)), "the one kept"),
        (None, None) => (ridx_format::WorkspaceIndex::open(root), "opened here"),
    };
    let Some(ws) = opened.ok().and_then(|ws| mr.replace_index(root, ws)) else { return false };
    super::rebase_open_buffers(ws, ov);
    super::logger::log_info(&format!("back to the published index of {} ({how}) in {} ms", root.display(), started.elapsed().as_millis()));
    true
}

/// The open buffers under `root` whose text is not the file's on disk: every edited one, not only those changed since
/// the last session index (that one compiled the others from their buffers too); and those as saved a request waits
/// for the diagnostics of (`wanted`).
fn edited_buffers(ov: &crate::overlay::OverlayManager, root: &Path, wanted: &dyn Fn(&Path) -> bool) -> Vec<Snapshot> {
    let mut out = Vec::new();
    for key in ov.open_file_paths() {
        let path = ridx_format::canonicalize_best_effort(Path::new(&key));
        if !path.starts_with(root) || path.extension().is_none_or(|x| x != "rs") {
            continue;
        }
        let Some(o) = ov.get(&key) else { continue };
        if wanted(&path) || std::fs::read_to_string(&path).ok().as_deref() != Some(o.text.as_str()) {
            out.push(Snapshot { text: o.text.clone(), instance: o.instance, key, path });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Removes the session directories (`<pid>-<n>`) of servers that ended: one killed, rather than shut down, leaves its
/// own behind. Only when the system says the process does not exist; a check that could not be made keeps the
/// directory (review of ca0c1ec7: a missing `kill` deleted a live server's session).
pub(crate) fn sweep_ended_servers(sessions: &Path) {
    let me = std::process::id().to_string();
    for entry in std::fs::read_dir(sessions).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((pid, n)) = name.split_once('-') else { continue };
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(pid) || !digits(n) || pid == me {
            continue;
        }
        if process_ended(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Whether `kill -0 <pid>` says there is no such process (ESRCH); `false` when it exists, is not ours (EPERM), or
/// the check failed. On Windows, whether `tasklist` lists no process of that id: Git's `kill` there knows only MSYS
/// processes and called a live server ended (windows-2022 runner).
fn process_ended(pid: &str) -> bool {
    if cfg!(windows) {
        let listed = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]).stdin(std::process::Stdio::null()).output();
        return listed.is_ok_and(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")));
    }
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| !o.status.success() && String::from_utf8_lossy(&o.stderr).to_ascii_lowercase().contains("no such process"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review of 13eacef0: a buffer as saved whose diagnostics a request waits for is compiled by the sessions too.
    #[test]
    fn test_a_buffer_as_saved_is_compiled_when_wanted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("a.rs").to_string_lossy().to_string();
        std::fs::write(&path, "x").unwrap();
        let mut ov = crate::overlay::OverlayManager::new();
        ov.open_with_provenance("file:///a.rs", &path, 1, "x".into(), true);
        assert!(edited_buffers(&ov, &root, &|_| false).is_empty(), "as saved: not compiled");
        let session = SessionIndexer::default();
        session.want(&PathBuf::from(&path), &root);
        assert!(session.is_wanted(&root, &PathBuf::from(&path)) && session.state_of(&root).0, "a session is due");
        assert_eq!(edited_buffers(&ov, &root, &|p| session.is_wanted(&root, p)).len(), 1);
        // Review of 7501440b: opened through a link, wanted by its path: the same buffer. (Unix: a symlink on Windows
        // needs a privilege the user may not have.)
        #[cfg(unix)]
        {
            let link = root.join("link.rs");
            std::os::unix::fs::symlink(root.join("a.rs"), &link).unwrap();
            let mut by_link = crate::overlay::OverlayManager::new();
            by_link.open_with_provenance("file:///link.rs", &link.to_string_lossy(), 1, "x".into(), true);
            assert_eq!(edited_buffers(&by_link, &root, &|p| session.is_wanted(&root, p)).len(), 1);
        }
    }

    /// Review of 88fe53d0: a build of a buffer closed or opened again since is not installed.
    #[test]
    fn test_a_build_is_of_buffers_still_open_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.rs").to_string_lossy().to_string();
        let mut ov = crate::overlay::OverlayManager::new();
        ov.open_with_provenance("file:///a.rs", &path, 1, "x".into(), true);
        let taken = vec![Snapshot { key: path.clone(), path: PathBuf::from(&path), text: "x".into(), instance: ov.get(&path).unwrap().instance }];
        assert!(still_open(&taken, &ov));
        ov.close_document(&path);
        assert!(!still_open(&taken, &ov), "closed");
        ov.open_with_provenance("file:///a.rs", &path, 1, "x".into(), true);
        assert!(!still_open(&taken, &ov), "opened again");
    }

    /// A run of this server's publishes the crates it compiled before it hands the rest to Cargo: the session answers on
    /// until the run ends. A manifest published by anyone else replaces it at once.
    #[test]
    fn test_a_root_being_reindexed_keeps_its_session_until_its_run_ends() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let session = SessionIndexer::default();
        let built = root.join("target/ridx/sessions/1-1");
        std::fs::create_dir_all(&built).unwrap();
        session.loaded(&root, &built, crate::lsp::session_index::published_stamp(&root));
        std::fs::write(root.join("target/ridx/ridx_manifest.json"), "{}").unwrap();
        let (mut mr, mut ov, flycheck) = (crate::lsp::MultiRootWorkspace::new(), crate::overlay::OverlayManager::new(), FlycheckState::new());
        let mut touched = Vec::new();
        step(&session, &[], &|_| true, &mut mr, &mut ov, &flycheck, &mut touched);
        assert_eq!(session.published_changed(), vec![root.clone()], "its run goes on: the session still answers");
        step(&session, &[], &|_| false, &mut mr, &mut ov, &flycheck, &mut touched);
        assert!(session.published_changed().is_empty(), "published by anyone else: the session gives way");
        flycheck.shutdown();
    }

    #[test]
    fn test_only_directories_of_ended_servers_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let mut alive = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let ended = {
            let mut c = std::process::Command::new("true").spawn().unwrap();
            let pid = c.id();
            c.wait().unwrap();
            pid
        };
        for name in [format!("{}-1", alive.id()), format!("{ended}-1"), format!("{}-2", std::process::id()), "notes".into(), "12x-1".into()] {
            std::fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        sweep_ended_servers(dir.path());
        let left: std::collections::BTreeSet<String> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(left.contains(&format!("{}-1", alive.id())), "a live server's session stays: {left:?}");
        assert!(!left.contains(&format!("{ended}-1")), "an ended one's goes: {left:?}");
        assert!(left.contains(&format!("{}-2", std::process::id())) && left.contains("notes") && left.contains("12x-1"), "{left:?}");
        let _ = alive.kill();
        let _ = alive.wait();
    }
}
