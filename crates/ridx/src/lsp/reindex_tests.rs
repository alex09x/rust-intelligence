/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Tests of `reindex`.

use super::*;

#[test]
fn startup_checks_wait_only_for_cold_roots_and_survive_a_failed_index() {
    let r = Reindexer::new();
    let cold = PathBuf::from("/cold");
    let warm = PathBuf::from("/warm");
    let registration = r.record(&cold, None).unwrap();
    assert_eq!(r.startup_checks(vec![cold.clone(), warm.clone()]), [warm]);
    assert!(r.check_deferred(&cold));
    r.record(&cold, Some((cold.join("lib.rs"), Some(1))));
    assert!(Reindexer::end_run(&r.roots, &r.finished, &r.ended, &cold, registration, None, None));
    assert!(r.take_startup_checks(&r.progress_snapshot().1).is_empty());
    assert!(!Reindexer::end_run(&r.roots, &r.finished, &r.ended, &cold, registration, Some("build failed".into()), None));
    let ended = r.progress_snapshot().1;
    assert_eq!(r.take_startup_checks(&ended), std::slice::from_ref(&cold));
    assert!(r.take_startup_checks(&ended).is_empty());
    assert!(!r.check_deferred(&cold));
}

#[test]
fn forgetting_a_cold_root_discards_its_deferred_check() {
    let r = Reindexer::new();
    let root = PathBuf::from("/old");
    r.mark_running(&root);
    assert!(r.startup_checks(vec![root.clone()]).is_empty());
    r.forget(&root);
    assert!(r.take_startup_checks(&[root]).is_empty());
}

#[test]
fn each_burst_during_a_run_requests_one_more_index() {
    let r = Reindexer::new();
    let root = Path::new("/workspace");
    let change = |v| r.record(root, Some((root.join("src/lib.rs"), Some(v))));
    let registration = change(0).unwrap();
    let finish = || Reindexer::end_run(&r.roots, &r.finished, &r.ended, root, registration, None, None);
    for first in [0, 10] {
        for v in first + 1..=first + 10 {
            assert!(change(v).is_none());
        }
        assert!(finish());
        r.take_finished();
        assert!(r.pending_of(root));
    }
    assert!(!finish());
    r.take_finished();
    assert!(!r.pending_of(root));
    assert_eq!(r.roots.lock().unwrap()[root].run, 3);
}

#[test]
fn generated_lock_does_not_queue_a_second_index_but_an_edit_does() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let manifest = root.join(MANIFEST);
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, r#"{"cargo_lock_hash":"0000000000000001"}"#).unwrap();
    let lock = root.join("Cargo.lock");
    for (hash, source, again) in [(1, false, false), (2, false, true), (1, true, true)] {
        let re = Reindexer::new();
        let id = re.record(root, None).unwrap();
        assert!(re.record(root, Some((lock.clone(), Some(hash)))).is_none());
        if source {
            assert!(re.record(root, Some((root.join("lib.rs"), Some(3)))).is_none());
        }
        assert_eq!(Reindexer::end_run(&re.roots, &re.finished, &re.ended, root, id, None, None), again);
        re.take_finished();
        assert_eq!(re.pending_of(root), again);
    }
    let re = Reindexer::new();
    assert!(re.record(root, Some((lock.clone(), Some(1)))).is_none());
    assert!(re.record(root, Some((lock, Some(2)))).is_some());
}

#[test]
fn test_only_an_indexed_workspace_is_reindexed_and_never_from_a_test_binary() {
    let dir = tempfile::tempdir().unwrap();
    let r = Reindexer::new();
    let src = dir.path().join("src/lib.rs");
    r.trigger_for_change(dir.path(), &src);
    assert!(r.roots.lock().unwrap().is_empty(), "no index, no run");
    std::fs::create_dir_all(dir.path().join("target/ridx")).unwrap();
    std::fs::write(dir.path().join("target/ridx/ridx_manifest.json"), "{}").unwrap();
    assert!(ridx_exe().is_none(), "the test binary is not ridx");
    r.trigger_for_change(dir.path(), &src);
    assert!(r.roots.lock().unwrap().is_empty());
}

#[test]
fn test_watch_registration_names_the_sources_of_the_index() {
    let reg = watch_registration(serde_json::json!("ridx-refresh-1"));
    assert_eq!(reg["method"], "client/registerCapability");
    let r = &reg["params"]["registrations"][0];
    assert_eq!(r["method"], "workspace/didChangeWatchedFiles");
    let globs: Vec<&str> = r["registerOptions"]["watchers"].as_array().unwrap().iter().map(|w| w["globPattern"].as_str().unwrap()).collect();
    assert_eq!(globs, ["**/*.rs", "**/Cargo.toml", "**/Cargo.lock"]);
}

/// In Zed: a saved buffer reverted by `git checkout` kept "unused import" from the check of the saved text. A text
/// not checked yet is checked once, whichever of a save and its watched-file event comes first, and whether or not
/// the editor already reloaded or edited the buffer (review of 3902e41c: comparing with the buffer restarted the
/// check after a save and further typing, and missed a checkout the editor reloaded before reporting it).
#[test]
fn test_each_text_of_a_source_is_checked_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let src = root.join("src/lib.rs");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    let fc = crate::lsp::presentation::flycheck::FlycheckState::new();
    std::fs::write(&src, "pub fn a() {}\n").unwrap();
    assert!(fc.mark_saved_for_check(&src), "a save: checked");
    assert!(!fc.mark_changed_for_check(&src), "its watched-file event after didSave: not again");
    assert!(!fc.mark_saved_for_check(&src), "a duplicate save must not restart the same check");
    let uri = crate::lsp::protocol::path_to_uri(src.to_str().unwrap());
    fc.set_latest_diagnostics(&uri, vec![serde_json::json!({"message":"previous error"})]);
    assert!(!fc.mark_changed_for_check(&src), "a delayed watch event cannot request a retry");
    assert!(fc.mark_saved_for_check(&src), "an explicit save retries a completed check with diagnostics");
    fc.set_latest_diagnostics(&uri, Vec::new());
    assert!(!fc.mark_saved_for_check(&src), "a successful retry has nothing to clear");
    std::fs::write(&src, "pub fn a() { let y = 2; }\n").unwrap();
    assert!(fc.mark_changed_for_check(&src), "Zed's watched-file event before didSave");
    assert!(!fc.mark_saved_for_check(&src), "then its didSave: the check of this text is running");
    assert!(!fc.mark_saved_for_check(&src));
    assert!(!fc.mark_changed_for_check(&src));
    std::fs::write(&src, "pub fn a() { let x = 1; }\n").unwrap();
    assert!(fc.mark_changed_for_check(&src), "a checkout, reloaded into the buffer or not");
    std::fs::remove_file(&src).unwrap();
    assert!(fc.mark_changed_for_check(&src), "a removed file");
    assert!(!fc.mark_changed_for_check(&src));
    assert!(is_checked_source(root, &src));
    assert!(!is_checked_source(root, &root.join("target/ridx/sources/1.rs")), "build output");
    assert!(!is_checked_source(root, &root.join("Cargo.toml")), "not a source");
}

/// A picked-up reindex asks the client to fetch again what came from the old index, for each kind it can refresh.
#[test]
fn test_refresh_requests_follow_the_client_capabilities() {
    let methods = |workspace_caps: serde_json::Value| {
        let mut lc = crate::lsp::lifecycle::LifecycleManager::new();
        let init = serde_json::json!({ "params": { "capabilities": { "workspace": workspace_caps } } });
        lc.handle_initialize(&init).unwrap();
        lc.index_refresh_requests().iter().map(|r| r["method"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    let zed = serde_json::json!({ "inlayHint": { "refreshSupport": true }, "semanticTokens": { "refreshSupport": true }, "codeLens": { "refreshSupport": true } });
    assert_eq!(methods(zed), ["workspace/inlayHint/refresh", "workspace/semanticTokens/refresh", "workspace/codeLens/refresh"]);
    assert_eq!(methods(serde_json::json!({ "inlayHint": { "refreshSupport": true }, "codeLens": { "refreshSupport": false } })), ["workspace/inlayHint/refresh"]);
    assert!(methods(serde_json::json!({})).is_empty());
    let r = Reindexer::new();
    assert!(r.take_finished().is_empty());
    r.finished.lock().unwrap().extend([(PathBuf::from("/w"), 1), (PathBuf::from("/v"), 1)]);
    assert_eq!(r.take_finished(), [PathBuf::from("/w"), PathBuf::from("/v")]);
    assert!(r.take_finished().is_empty(), "taken once");
}

/// In Zed on hl-order-book-server, never indexed, a click on `NativeExecutor` went nowhere: a Cargo workspace
/// without an index gets its first one, not a folder without `Cargo.toml`, nor a library's sources in a cache.
#[test]
fn test_a_cargo_workspace_without_an_index_is_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(!needs_first_index(root), "no Cargo.toml");
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"w\"\n").unwrap();
    assert!(needs_first_index(root));
    let registry = root.join(".cargo/registry/src/index.crates.io-1/serde-1.0.0");
    std::fs::create_dir_all(&registry).unwrap();
    std::fs::write(registry.join("Cargo.toml"), "[package]\nname = \"serde\"\n").unwrap();
    assert!(!needs_first_index(&registry), "a dependency's sources");
    std::fs::create_dir_all(root.join("target/ridx")).unwrap();
    std::fs::write(root.join(MANIFEST), "{}").unwrap();
    assert!(!needs_first_index(root), "indexed");

    let r = Reindexer::new();
    r.index_if_missing(dir.path());
    assert!(r.running().is_empty(), "the test binary runs no indexing");
    r.roots.lock().unwrap().entry(PathBuf::from("/b")).or_default().running_since = Some(SystemTime::now());
    r.roots.lock().unwrap().entry(PathBuf::from("/a")).or_default().running_since = Some(SystemTime::now());
    r.roots.lock().unwrap().entry(PathBuf::from("/idle")).or_default();
    assert_eq!(r.running(), [PathBuf::from("/a"), PathBuf::from("/b")]);

    r.queue_first_index(dir.path());
    r.start_queued();
    assert!(r.queued.lock().unwrap().is_empty(), "the folders of `initialize` are taken at `initialized`");
}

/// Review of 30e62913: during a first run a save in a member crate went to that crate, a save in an unindexed second
/// root to the indexed first one, and a root reached through a symlink was a second root.
#[test]
fn test_a_saved_file_goes_to_the_root_being_indexed() {
    use crate::lsp::dispatch::workspace_root_of;
    let dir = tempfile::tempdir().unwrap();
    let base = ridx_format::canonicalize_best_effort(dir.path());
    let (a, b) = (base.join("a"), base.join("b"));
    for (root, member) in [(&a, "core"), (&b, "server")] {
        std::fs::create_dir_all(root.join(member).join("src")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(root.join(member).join("Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(root.join(member).join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    }
    let a_src = a.join("core/src/lib.rs");
    let mut w = ridx_format::writer::IndexWriter::new("core", "0.1.0");
    w.get_or_insert_file(a_src.to_str().unwrap());
    std::fs::create_dir_all(a.join("target/ridx")).unwrap();
    w.write_to(&mut std::fs::File::create(a.join("target/ridx/core.ridx")).unwrap()).unwrap();
    let mut mr = crate::lsp::workspace::MultiRootWorkspace::new();
    mr.open_from_folders(&[a.clone(), b.clone()]);
    assert_eq!(mr.len(), 1, "only the indexed root opens");
    let loaded = mr.all_workspaces().next().and_then(|ws| ws.workspace_root()).map(ridx_format::canonicalize_best_effort);

    let r = Reindexer::new();
    let b_src = b.join("server/src/lib.rs");
    assert_eq!(workspace_root_of(&mr, &r, &b_src), Some(b.join("server")), "nothing indexes b: its nearest Cargo.toml");
    r.roots.lock().unwrap().entry(b.clone()).or_default().running_since = Some(SystemTime::now());
    assert_eq!(workspace_root_of(&mr, &r, &b_src), Some(b.clone()), "b's first run: b, not its member crate");
    assert_eq!(r.root_for(&b_src), Some(b.clone()));
    let a_root = workspace_root_of(&mr, &r, &a_src).unwrap();
    assert!(a_root.starts_with(&a) && loaded.is_none_or(|l| l == a_root), "a file of a stays with a: {a_root:?}");

    #[cfg(unix)]
    {
        let link = base.join("link");
        std::os::unix::fs::symlink(&b, &link).unwrap();
        assert_eq!(workspace_root_of(&mr, &r, &link.join("server/src/lib.rs")), Some(b.clone()), "one root through a symlink");
    }
}

/// Review of 11a609ef: `running` and the runs ended were read apart; a run ending between the reads closed the
/// progress with its failure, and the next look found it in `ended` and showed it begun and ended a second time.
#[test]
fn test_a_run_is_reported_once_by_the_progress() {
    let reindex = Reindexer::new();
    let a = PathBuf::from("/w/a");
    reindex.roots.lock().unwrap().insert(a.clone(), RootState { running_since: Some(SystemTime::now()), ..RootState::default() });
    let failed = |r: &Path| reindex.status_of(r).1;
    let mut progress = crate::lsp::index_progress::IndexProgress::default();
    let mut out = Vec::new();
    let next = || "r".to_string();
    let (running, ended) = reindex.progress_snapshot();
    assert_eq!((running.clone(), ended.clone()), (vec![a.clone()], vec![]));
    progress.sync(&mut out, running, ended, next, failed, |_| None).unwrap();
    {
        // The worker ends the run as `start` does: under the roots' lock.
        let mut roots = reindex.roots.lock().unwrap();
        let st = roots.get_mut(&a).unwrap();
        st.last_error = Some("ridx index failed: no driver".into());
        reindex.ended.lock().unwrap().push(a.clone());
        st.running_since = None;
    }
    for _ in 0..2 {
        let (running, ended) = reindex.progress_snapshot();
        progress.sync(&mut out, running, ended, next, failed, |_| None).unwrap();
    }
    let text = String::from_utf8_lossy(&out);
    assert_eq!(text.matches("\"kind\":\"end\"").count(), 1, "{text}");
    assert_eq!(text.matches("\"kind\":\"begin\"").count(), 1, "{text}");
    assert!(text.contains("Indexing failed: a: ridx index failed: no driver"), "{text}");
}

/// prod-code, m=20734: a change recorded is pending until an index read after it is loaded, whatever its mtime says
/// (a sync keeping the old one); the same content again is no new change, a run failing covers nothing.
#[test]
fn test_a_change_is_pending_until_an_index_read_after_it_is_loaded() {
    let r = Reindexer::new();
    let root = Path::new("/w");
    let lib = || (PathBuf::from("/w/src/lib.rs"), Some(1));
    let end = |error: Option<&str>| {
        let registration = r.roots.lock().unwrap()[root].registration;
        Reindexer::end_run(&r.roots, &r.finished, &r.ended, root, registration, error.map(str::to_string), None)
    };
    assert!(!r.pending_of(root), "nothing recorded");
    assert!(r.record(root, Some(lib())).is_some(), "a run starts");
    assert!(r.pending_of(root));
    assert!(r.record(root, Some(lib())).is_none(), "its second event: no run");
    assert!(r.record(root, Some((PathBuf::from("/w/src/a.rs"), None))).is_none(), "a removal while it runs: queued");
    assert!(end(None), "the queued run starts");
    assert_eq!(r.take_finished(), [root.to_path_buf()]);
    assert!(r.pending_of(root), "the removal is read by the second run");
    assert!(!end(None));
    r.take_finished();
    assert!(!r.pending_of(root), "loaded");
    assert!(r.record(root, Some(lib())).is_none(), "content read already: no run, nothing pending");
    assert!(!r.pending_of(root));
    assert!(r.record(root, Some((PathBuf::from("/w/src/lib.rs"), Some(2)))).is_some());
    assert!(!end(Some("error: x")));
    assert!(r.take_finished().is_empty());
    assert!(r.pending_of(root), "a failed run covers nothing");
    let r2 = Reindexer::new();
    assert!(r2.record(root, None).is_some() && !r2.pending_of(root), "a first index records no change");
}

/// prod-code #2101: while a run rebuilds a root, `ridx/status` says which files the loaded index does not cover yet and
/// how long the run has been going, so a client can answer from the loaded index meanwhile.
#[test]
fn test_status_names_the_files_no_loaded_index_covers_yet() {
    let r = Reindexer::new();
    let root = Path::new("/w");
    let end = |error: Option<&str>| {
        let registration = r.roots.lock().unwrap()[root].registration;
        Reindexer::end_run(&r.roots, &r.finished, &r.ended, root, registration, error.map(str::to_string), None)
    };
    assert_eq!(r.staleness_of(root), (vec![], None), "an unknown root");
    r.record(root, Some((PathBuf::from("/w/src/lib.rs"), Some(1))));
    let (files, running) = r.staleness_of(root);
    assert_eq!(files, [PathBuf::from("/w/src/lib.rs")]);
    assert!(running.is_some(), "a run is going");
    r.record(root, Some((PathBuf::from("/w/src/a.rs"), Some(2))));
    assert!(end(None), "the run queued for a.rs starts");
    r.take_finished();
    assert_eq!(r.staleness_of(root).0, [PathBuf::from("/w/src/a.rs")], "lib.rs is covered, a.rs is read by the next run");
    assert!(!end(Some("error: x")));
    r.take_finished();
    let (files, running) = r.staleness_of(root);
    assert_eq!(files, [PathBuf::from("/w/src/a.rs")], "a failed run covers nothing");
    assert_eq!(running, None, "idle");
}

/// prod-code (m=24266): a crate nested in a workspace that does not list it failed with "Error: cargo check exited with
/// status exit status: 101" as its reason; Cargo's own reason was the line that says what to fix.
#[test]
fn test_a_failed_run_gives_the_first_error_cargo_wrote() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("reindex.log");
    let reason = |text: &str| {
        std::fs::write(&log, text).unwrap();
        failure_reason(&log)
    };
    let nested = "  Action         : cargo check with RUSTC_WRAPPER...\nerror: current package believes it's in a workspace when it's not:\ncurrent:   /w/cts/Cargo.toml\nworkspace: /w/Cargo.toml\n\nthis may be fixable by adding `cts` to the `workspace.members` array\nError: cargo check exited with status 101\n";
    let r = reason(nested);
    assert!(r.starts_with("ridx index failed: error: current package believes it's in a workspace when it's not (output in "), "{r}");
    assert!(!r.contains("exited with"), "{r}");
    let compile = "    Checking bad v0.1.0 (/w/bad)\nerror[E0425]: cannot find function `undefined_fn` in this scope\n --> src/main.rs:3:5\n  |\n3 |     undefined_fn();\n\nerror: could not compile `bad` (bin \"bad\") due to 1 previous error\nError: cargo check exited with status 101\n";
    let r = reason(compile);
    assert!(r.starts_with("ridx index failed: error[E0425]: cannot find function `undefined_fn` in this scope (src/main.rs:3:5) (output in "), "{r}");
    let killed = "    Checking big v0.1.0 (/w/big)\nError: cargo check exited with signal: 9 (SIGKILL)\n";
    assert!(reason(killed).starts_with("ridx index failed: Error: cargo check exited with signal: 9 (SIGKILL) (output in "), "nothing from Cargo: the run's own line");
    assert!(reason("    Checking big v0.1.0 (/w/big)\n").starts_with("ridx index failed: Checking big v0.1.0 (/w/big) (output in "), "no error at all: the last line");
    // Cargo's progress (`index_command`) ends with `\r`, and the next message follows it on the same line.
    let progress = "    Building [=====>      ] 5/9: bad                    \rerror[E0425]: cannot find function `undefined_fn` in this scope\n --> src/main.rs:3:5\n\nerror: could not compile `bad`\n    Building [======>     ] 6/9: c                      \rError: cargo check exited with status 101\n";
    let r = reason(progress);
    assert!(r.starts_with("ridx index failed: error[E0425]: cannot find function `undefined_fn` in this scope (src/main.rs:3:5) (output in "), "{r}");
    let r = reason("    Checking big v0.1.0 (/w/big)\n    Building [===>        ] 3/9: big                    \r");
    assert!(r.starts_with("ridx index failed: Checking big v0.1.0 (/w/big) (output in "), "the progress is no line of its own: {r}");
}
