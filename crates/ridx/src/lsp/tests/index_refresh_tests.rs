/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A loaded index asks the client to fetch again what it shows, once, and never after `shutdown`.

use crate::lsp::dispatch::{load_finished_index, reload_changed_index};
use crate::lsp::lifecycle::LifecycleManager;
use crate::lsp::workspace::MultiRootWorkspace;
use crate::overlay::OverlayManager;
use ridx_format::writer::IndexWriter;
use serde_json::json;
use std::path::Path;

fn write_index(path: &Path, file: &str, hash: u64) {
    let mut w = IndexWriter::new("demo", "0.1.0");
    w.get_or_insert_file(file);
    w.add_file_hash(file, hash);
    // Beside the mapped shard and renamed over it, as the indexer publishes: Windows refuses a write into it.
    let tmp = path.with_extension("ridx.tmp");
    w.write_to(&mut std::fs::File::create(&tmp).unwrap()).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

fn refreshes(out: &[u8]) -> usize {
    String::from_utf8_lossy(out).matches("workspace/inlayHint/refresh").count()
}

/// Review of aef1571e: an index written by `ridx index` by hand reloaded without telling the client, and a reindex
/// ending between `shutdown` and `exit` still wrote requests.
#[test]
fn test_reloaded_index_refreshes_the_client_once_and_not_after_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let (src, idx) = (dir.path().join("lib.rs"), dir.path().join("index.ridx"));
    std::fs::write(&src, "pub fn a() {}\n").unwrap();
    write_index(&idx, src.to_str().unwrap(), 1);

    let mut lifecycle = LifecycleManager::new();
    let init = json!({ "params": { "capabilities": { "workspace": { "inlayHint": { "refreshSupport": true } } } } });
    lifecycle.handle_initialize(&init).unwrap();
    let mut mr = MultiRootWorkspace::new();
    mr.add_root(idx.clone());
    let mut ov = OverlayManager::new();

    let mut out = Vec::new();
    reload_changed_index(&mut out, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!(refreshes(&out), 0, "nothing changed");

    std::thread::sleep(std::time::Duration::from_millis(20));
    write_index(&idx, src.to_str().unwrap(), 2);
    reload_changed_index(&mut out, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!(refreshes(&out), 1, "a new index");
    reload_changed_index(&mut out, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!(refreshes(&out), 1, "loaded once");

    lifecycle.handle_shutdown().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    write_index(&idx, src.to_str().unwrap(), 3);
    let mut after = Vec::new();
    reload_changed_index(&mut after, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!(refreshes(&after), 0, "nothing goes out after shutdown");
}

/// In Zed on hl-order-book-server, opened without an index, the index `ridx index` then built was never read: the
/// root had not joined the workspace, and nothing reloads a root that is not there.
#[test]
fn test_a_first_index_joins_the_workspace_when_its_run_ends() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let src = root.join("src/lib.rs");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    std::fs::write(&src, "pub fn a() {}\n").unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();

    let mut lifecycle = LifecycleManager::new();
    let init = json!({ "params": { "capabilities": { "workspace": { "inlayHint": { "refreshSupport": true } } } } });
    lifecycle.handle_initialize(&init).unwrap();
    let mut mr = MultiRootWorkspace::new();
    mr.open_from_folders(std::slice::from_ref(&root));
    assert!(mr.is_empty(), "no index yet: the root cannot be opened");
    let mut ov = OverlayManager::new();
    let file = src.to_str().unwrap();
    ov.open_with_source_hash(&format!("file://{file}"), file, 0, "pub fn a() {}\n".to_string(), mr.source_hash_for_file(file));
    assert!(ov.get(file).unwrap().compiled_text.is_none());
    assert!(ov.get(file).unwrap().unhashed_source, "no index records it yet");

    std::fs::create_dir_all(root.join("target/ridx")).unwrap();
    write_index(&root.join("target/ridx/demo.ridx"), file, ridx_format::normalized_source_hash(b"pub fn a() {}\n"));
    let mut out = Vec::new();
    load_finished_index(&mut out, &mut lifecycle, &mut mr, &mut ov, std::slice::from_ref(&root)).unwrap();
    assert_eq!(mr.len(), 1, "the first index is loaded");
    assert_eq!(refreshes(&out), 1, "and the client fetches again");
    // The E2E run on a copy of hl-order-book-server: the file opened before the index still answered nothing.
    assert_eq!(ov.get(file).unwrap().compiled_text.as_deref(), Some("pub fn a() {}\n"), "a buffer opened before takes the index as its base");
    assert!(!ov.get(file).unwrap().unhashed_source, "review of 30e62913: a workspace file again, not a library source");
    load_finished_index(&mut out, &mut lifecycle, &mut mr, &mut ov, std::slice::from_ref(&root)).unwrap();
    assert_eq!((mr.len(), refreshes(&out)), (1, 1), "a root is added once");
}

/// In Zed on a workspace of 1,090 crates every request waited 0.85 s after a save: the index a run published, and each
/// session index, was opened on the server loop. One opened off the loop is loaded as it is.
#[test]
fn test_an_index_opened_off_the_loop_is_loaded_in_place_of_opening_one() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("w/target/ridx")).unwrap();
    let root = dir.path().join("w").canonicalize().unwrap();
    let file = root.join("src/lib.rs");
    let file = file.to_str().unwrap();
    write_index(&root.join("target/ridx/demo.ridx"), file, 1);
    let elsewhere = dir.path().join("opened");
    std::fs::create_dir_all(&elsewhere).unwrap();
    write_index(&elsewhere.join("demo.ridx"), file, 2);

    let mut lifecycle = LifecycleManager::new();
    let init = json!({ "params": { "capabilities": { "workspace": { "inlayHint": { "refreshSupport": true } } } } });
    lifecycle.handle_initialize(&init).unwrap();
    let mut mr = MultiRootWorkspace::new();
    mr.open_from_folders(std::slice::from_ref(&root));
    assert_eq!(mr.source_hash_for_file(file), Some(1));
    let mut ov = OverlayManager::new();

    mr.set_ready(root.clone(), ridx_format::WorkspaceIndex::open(&elsewhere).unwrap());
    mr.set_ready(dir.path().join("not-a-root"), ridx_format::WorkspaceIndex::open(&elsewhere).unwrap());
    let mut out = Vec::new();
    reload_changed_index(&mut out, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!(mr.source_hash_for_file(file), Some(2), "the index opened off the loop answers");
    assert_eq!(refreshes(&out), 1, "and the client fetches again");
    reload_changed_index(&mut out, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!((mr.len(), refreshes(&out)), (1, 1), "loaded once; one for no root is dropped");
}

/// On a workspace of 1,090 crates a request stalled 0.5 s after each reindex: the run published its index and, while it
/// opened it for the server, a request found the manifest changed and reloaded the index on the loop. A root this
/// server's run is reindexing is not reloaded on a request; its run brings the index.
#[test]
fn test_a_root_being_reindexed_is_not_reloaded_on_a_request() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("w/target/ridx")).unwrap();
    let root = dir.path().join("w").canonicalize().unwrap();
    let file = root.join("src/lib.rs");
    let file = file.to_str().unwrap();
    let idx = root.join("target/ridx/demo.ridx");
    write_index(&idx, file, 1);

    let mut lifecycle = LifecycleManager::new();
    let init = json!({ "params": { "capabilities": { "workspace": { "inlayHint": { "refreshSupport": true } } } } });
    lifecycle.handle_initialize(&init).unwrap();
    let mut mr = MultiRootWorkspace::new();
    mr.open_from_folders(std::slice::from_ref(&root));
    let mut ov = OverlayManager::new();

    lifecycle.reindex.mark_running(&root);
    std::thread::sleep(std::time::Duration::from_millis(20));
    write_index(&idx, file, 2);
    let mut out = Vec::new();
    reload_changed_index(&mut out, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!((mr.source_hash_for_file(file), refreshes(&out)), (Some(1), 0), "its run is going: not reloaded here");

    lifecycle.reindex = crate::lsp::reindex::Reindexer::new();
    reload_changed_index(&mut out, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!((mr.source_hash_for_file(file), refreshes(&out)), (Some(2), 1), "no run: reloaded");
}

/// The run has ended and opened the index it published, and the loop has not taken it yet: a request in between found
/// the manifest changed and read every shard again on the loop (366 ms on a workspace of 519 crates), just before the
/// loop loaded the index the run had opened.
#[test]
fn test_a_root_whose_run_ended_is_not_reloaded_before_its_index_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("w/target/ridx")).unwrap();
    let root = dir.path().join("w").canonicalize().unwrap();
    let file = root.join("src/lib.rs");
    let file = file.to_str().unwrap();
    let idx = root.join("target/ridx/demo.ridx");
    write_index(&idx, file, 1);

    let mut lifecycle = LifecycleManager::new();
    let init = json!({ "params": { "capabilities": { "workspace": { "inlayHint": { "refreshSupport": true } } } } });
    lifecycle.handle_initialize(&init).unwrap();
    let mut mr = MultiRootWorkspace::new();
    mr.open_from_folders(std::slice::from_ref(&root));
    let mut ov = OverlayManager::new();

    std::thread::sleep(std::time::Duration::from_millis(20));
    write_index(&idx, file, 2);
    lifecycle.reindex.mark_ended_with(&root, ridx_format::WorkspaceIndex::open(&root).unwrap());
    let mut out = Vec::new();
    reload_changed_index(&mut out, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!((mr.source_hash_for_file(file), refreshes(&out)), (Some(1), 0), "its run brings the index: not reloaded here");

    // The loop takes the index the run opened and loads it.
    let taken = lifecycle.reindex.take_opened(std::slice::from_ref(&root));
    assert_eq!(taken.len(), 1);
    for (r, ws) in taken {
        mr.set_ready(r, ws);
    }
    reload_changed_index(&mut out, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!((mr.source_hash_for_file(file), refreshes(&out)), (Some(2), 1), "the index the run opened is loaded");

    // A change on disk after that loads on a request as before (review of PR #30).
    std::thread::sleep(std::time::Duration::from_millis(20));
    write_index(&idx, file, 3);
    reload_changed_index(&mut out, &mut lifecycle, &mut mr, &mut ov).unwrap();
    assert_eq!((mr.source_hash_for_file(file), refreshes(&out)), (Some(3), 2), "a later change on disk loads");
}
