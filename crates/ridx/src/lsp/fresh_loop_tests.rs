/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Requests on a root whose index failed (prod-code, m=19837; review of b3d0d293), and the workspace a held pull and
//! the document's status follow (review of 775998ea).

use super::*;
use crate::lsp::reindex::Reindexer;
use crate::lsp::MultiRootWorkspace;
use std::collections::HashSet;

/// A Cargo package at `root` with `src/lib.rs`.
pub(super) fn package(root: &Path) {
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"w\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
}

/// A published index of `root` holding `src/lib.rs`, as `ridx index` leaves it.
pub(super) fn publish_index(root: &Path) {
    let variant = root.join("target/ridx/variants/dev");
    std::fs::create_dir_all(variant.join(".deps")).unwrap();
    let mut w = ridx_format::IndexWriter::new("w", "0.1.0");
    w.get_or_insert_file("src/lib.rs");
    w.write_to(&mut std::fs::File::create(variant.join("w.ridx")).unwrap()).unwrap();
    let meta = json!({ "name": "w", "version": "0.1.0", "source_root": root.display().to_string(), "target_kind": "lib", "is_dependency": false });
    std::fs::write(variant.join(".deps/w.json"), meta.to_string()).unwrap();
    let manifest = json!({ "version": "2.0", "format_version": ridx_format::CURRENT_FORMAT_VERSION, "extractor_version": ridx_format::EXTRACTOR_VERSION,
        "active_variant_id": "dev", "variant_dir": "variants/dev", "workspace_root": root.display().to_string() });
    std::fs::write(root.join("target/ridx/ridx_manifest.json"), manifest.to_string()).unwrap();
}

fn references(root: &Path, id: u64, min_version: Option<i64>) -> Value {
    let mut params = json!({ "textDocument": { "uri": format!("file://{}", root.join("src/lib.rs").display()) }, "position": { "line": 0, "character": 7 }, "context": { "includeDeclaration": true } });
    if let Some(v) = min_version {
        params["minVersion"] = json!(v);
    }
    json!({ "jsonrpc": "2.0", "id": id, "method": "textDocument/references", "params": params })
}

pub(super) fn answers(out: &[u8]) -> Vec<Value> {
    let text = String::from_utf8_lossy(out);
    text.split("Content-Length:").filter_map(|m| m.find('{').map(|i| serde_json::from_str(m[i..].trim()).unwrap())).collect()
}

/// A loop at the point a request arrives: initialized on the folder `root`.
pub(super) struct Loop {
    gate: Gate,
    pub(super) lifecycle: crate::lsp::LifecycleManager,
    pub(super) mr: MultiRootWorkspace,
    pub(super) ov: crate::overlay::OverlayManager,
    pub(super) session: SessionIndexer,
    cancelled: Mutex<HashSet<Value>>,
}

impl Loop {
    pub(super) fn new(root: &Path) -> Self {
        let mut lifecycle = crate::lsp::LifecycleManager::new();
        let init = json!({ "id": 1, "method": "initialize", "params": { "capabilities": {}, "workspaceFolders": [{ "uri": format!("file://{}", root.display()), "name": "w" }] } });
        lifecycle.handle_initialize(&init).unwrap();
        let mut gate = Gate::default();
        gate.initialized(&init, &lifecycle.reindex);
        Self { gate, lifecycle, mr: MultiRootWorkspace::new(), ov: crate::overlay::OverlayManager::new(), session: SessionIndexer::default(), cancelled: Mutex::default() }
    }

    pub(super) fn intercept(&mut self, msg: Value, out: &mut Vec<u8>) -> Option<Value> {
        intercept(msg, &mut self.gate, out, &mut self.lifecycle, &mut self.mr, &mut self.ov, &self.session, &self.cancelled).unwrap()
    }

    /// The requests held whose wait is over.
    pub(super) fn release(&mut self, out: &mut Vec<u8>) -> Vec<Value> {
        release_waiting(&mut self.gate, out, &mut self.lifecycle, &mut self.mr, &mut self.ov, &self.session, &self.cancelled).unwrap()
    }
}

/// The index published by hand after the run failed answers: it is loaded before the failure is judged.
#[test]
fn test_an_index_published_after_the_failure_answers() {
    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    package(&root);
    let mut l = Loop::new(&root);
    l.lifecycle.reindex.fail_for_test(&root, "ridx index failed: no driver");
    let mut out = Vec::new();
    assert!(l.intercept(references(&root, 2, None), &mut out).is_none());
    assert_eq!(answers(&out)[0]["error"]["data"]["reason"], "indexFailed", "no index yet: refused");

    publish_index(&root);
    let mut out = Vec::new();
    let passed = l.intercept(references(&root, 3, Some(1)), &mut out);
    assert!(answers(&out).iter().all(|a| a["id"] != 3), "not refused: {:?}", answers(&out));
    assert!(passed.is_some(), "the file is not open: no version to wait for, answered from the index loaded");
    assert!(l.mr.roots().any(|r| r == root), "the published index was loaded");
}

/// prod-code #51: a server started while another process wrote the first index opened none at `initialize`, and by
/// `initialized` there was one, so it built none of its own: each request on a file answered `null` (`expandMacro` of
/// an edited buffer), until a `ridx/status` loaded it. A request on a file no loaded index holds loads it first.
#[test]
fn test_an_index_another_process_published_after_initialize_answers() {
    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    package(&root);
    let mut l = Loop::new(&root);
    assert!(l.mr.is_empty(), "no index at `initialize`");
    publish_index(&root);
    let uri = format!("file://{}", root.join("src/lib.rs").display());
    let expand = json!({ "jsonrpc": "2.0", "id": 4, "method": "ridx/expandMacro", "params": { "textDocument": { "uri": uri }, "position": { "line": 0, "character": 7 } } });
    let mut out = Vec::new();
    assert!(l.intercept(expand.clone(), &mut out).is_some(), "dispatched");
    assert!(l.mr.roots().any(|r| r == root), "the published index was loaded before it");

    // ocr review: a nested folder of the session is not stood for by the outer one loaded.
    let nested = root.join("nested");
    package(&nested);
    l.gate.folders.add_root(&nested);
    publish_index(&nested);
    let mut on_nested = expand;
    on_nested["params"]["textDocument"]["uri"] = json!(format!("file://{}", nested.join("src/lib.rs").display()));
    assert!(l.intercept(on_nested, &mut out).is_some());
    assert!(l.mr.roots().any(|r| r == nested), "the nested root's index was loaded too");

    // And a workspace-wide request, which names no document.
    let other = root.join("other");
    package(&other);
    l.gate.folders.add_root(&other);
    publish_index(&other);
    let symbols = json!({ "jsonrpc": "2.0", "id": 5, "method": "workspace/symbol", "params": { "query": "a" } });
    assert!(l.intercept(symbols, &mut out).is_some());
    assert!(l.mr.roots().any(|r| r == other), "loaded before `workspace/symbol`");
}

/// A nested workspace whose own index failed is not hidden by the outer one loaded.
#[test]
fn test_a_loaded_outer_workspace_does_not_hide_a_failed_nested_one() {
    let dir = tempfile::tempdir().unwrap();
    let outer = ridx_format::canonicalize_best_effort(dir.path());
    package(&outer);
    publish_index(&outer);
    let nested = outer.join("nested");
    package(&nested);
    let mut mr = MultiRootWorkspace::new();
    assert!(mr.add_root(outer.clone()));
    let reindex = Reindexer::new();
    reindex.fail_for_test(&nested, "ridx index failed: no driver");
    let (root, _) = index_failed(&references(&nested, 1, None), &mr, &reindex).expect("the nested root's failure");
    assert_eq!(root, nested);
    assert!(index_failed(&references(&outer, 2, None), &mr, &reindex).is_none(), "the outer one answers");
}

/// A lone `.ridx` loaded for a root records no workspace root; it is still the root's index.
#[test]
fn test_a_lone_shard_loaded_counts_as_an_index() {
    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    package(&root);
    let mut w = ridx_format::IndexWriter::new("w", "0.1.0");
    w.get_or_insert_file("src/lib.rs");
    w.write_to(&mut std::fs::File::create(root.join("manual.ridx")).unwrap()).unwrap();
    let mut mr = MultiRootWorkspace::new();
    assert!(mr.add_root(root.join("manual.ridx")));
    assert!(mr.first_workspace().is_some_and(|ws| ws.workspace_root().is_none()));
    let reindex = Reindexer::new();
    reindex.fail_for_test(&root, "ridx index failed: no driver");
    assert!(index_failed(&references(&root, 1, None), &mr, &reindex).is_none(), "the loaded shard answers");
}

/// A request held for its version when the run failed gets the failure at the next turn, not a timeout.
#[test]
fn test_a_held_request_gets_the_failure() {
    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    package(&root);
    let mut l = Loop::new(&root);
    let file = root.join("src/lib.rs").display().to_string();
    l.ov.open_document(&format!("file://{file}"), &file, 1, "pub fn a() {}\n".to_string());
    let mut out = Vec::new();
    assert!(l.intercept(references(&root, 2, Some(1)), &mut out).is_none(), "held: no index covers version 1");
    assert!(!l.gate.waiting.is_empty());

    l.lifecycle.reindex.fail_for_test(&root, "ridx index failed: no driver");
    let mut out = Vec::new();
    assert!(l.release(&mut out).is_empty());
    let a = answers(&out);
    let answer = a.iter().find(|a| a["id"] == 2).unwrap_or_else(|| panic!("answered: {a:?}"));
    assert_eq!(answer["error"]["data"]["reason"], "indexFailed");
    assert!(l.gate.waiting.is_empty(), "taken out of the waiting requests");
}

/// Review of 11a609ef: an index opened as its directory (`--index-path W/target/ridx`) is bound to that directory and
/// records `W` as its workspace root; it answers for `W` after a later run failed.
#[test]
fn test_an_index_opened_as_its_directory_answers_for_its_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    package(&root);
    publish_index(&root);
    let mut mr = MultiRootWorkspace::new();
    assert!(mr.add_root(root.join("target/ridx")));
    assert_eq!(mr.first_workspace().and_then(|ws| ws.workspace_root()).map(ridx_format::canonicalize_best_effort), Some(root.clone()));
    let reindex = Reindexer::new();
    reindex.fail_for_test(&root, "ridx index failed: a newer build failed");
    assert!(index_failed(&references(&root, 1, None), &mr, &reindex).is_none(), "the index loaded answers");
}

/// Review of 3e51faf9: a nested workspace's index opened as its directory, then the enclosing one: the guard let a
/// request on the nested workspace through, and the enclosing index answered it. Both now go by the root the directory
/// is bound to, the nested workspace.
#[test]
fn test_the_index_admitted_is_the_index_answering() {
    let dir = tempfile::tempdir().unwrap();
    let outer = ridx_format::canonicalize_best_effort(dir.path());
    let nested = outer.join("nested");
    for root in [&outer, &nested] {
        package(root);
        publish_index(root);
    }
    let mut mr = MultiRootWorkspace::new();
    assert!(mr.add_root(nested.join("target/ridx")));
    assert!(mr.add_root(outer.clone()));
    let reindex = Reindexer::new();
    reindex.fail_for_test(&nested, "ridx index failed: a newer build failed");
    let request = references(&nested, 1, None);
    assert!(index_failed(&request, &mr, &reindex).is_none(), "the nested index loaded answers");
    let answering = mr.doc_ws(&request).and_then(|ws| ws.workspace_root()).map(ridx_format::canonicalize_best_effort);
    assert_eq!(answering, Some(nested.clone()), "and it is the one answering");
    assert!(!mr.add_root(nested.join("target/ridx")), "the same index is not loaded twice");
    assert!(mr.remove_root(&nested.join("target/ridx")), "removed by the directory it was opened as");
    assert!(mr.roots().all(|r| r != nested), "{:?}", mr.roots().collect::<Vec<_>>());
    assert!(mr.roots().any(|r| r == outer), "the enclosing one stays");
}

/// A shard of `root`'s package and its sidecar in `dir`.
fn shard_in(dir: &Path, root: &Path) {
    std::fs::create_dir_all(dir.join(".deps")).unwrap();
    let mut w = ridx_format::IndexWriter::new("w", "0.1.0");
    w.get_or_insert_file("src/lib.rs");
    w.write_to(&mut std::fs::File::create(dir.join("w.ridx")).unwrap()).unwrap();
    let meta = json!({ "name": "w", "version": "0.1.0", "source_root": root.display().to_string(), "target_kind": "lib", "is_dependency": false });
    std::fs::write(dir.join(".deps/w.json"), meta.to_string()).unwrap();
}

fn manifest(root: &Path) -> Value {
    json!({ "version": "2.0", "format_version": ridx_format::CURRENT_FORMAT_VERSION, "extractor_version": ridx_format::EXTRACTOR_VERSION,
        "active_variant_id": "dev", "variant_dir": "variants/dev", "workspace_root": root.display().to_string() })
}

/// Review of 6b8ee66c: every place an index is opened by (a flat `target/ridx`, a variant directory, an index kept
/// outside the workspace) answers for the workspace it records, after a later run of it failed, and is removed by
/// that place.
#[test]
fn test_every_form_of_an_index_directory_answers_for_its_workspace() {
    let elsewhere = tempfile::tempdir().unwrap();
    for form in ["flat", "variant", "elsewhere"] {
        let dir = tempfile::tempdir().unwrap();
        let root = ridx_format::canonicalize_best_effort(dir.path());
        package(&root);
        let opened = match form {
            "flat" => {
                shard_in(&root.join("target/ridx"), &root);
                root.join("target/ridx")
            }
            "variant" => {
                let variant = root.join("target/ridx/variants/dev");
                shard_in(&variant, &root);
                std::fs::write(variant.join("variant_manifest.json"), manifest(&root).to_string()).unwrap();
                variant
            }
            _ => {
                let kept = ridx_format::canonicalize_best_effort(elsewhere.path()).join(format!("kept-{}", std::process::id()));
                shard_in(&kept.join("variants/dev"), &root);
                std::fs::write(kept.join("ridx_manifest.json"), manifest(&root).to_string()).unwrap();
                kept
            }
        };
        let mut mr = MultiRootWorkspace::new();
        assert!(mr.add_root(opened.clone()), "{form}");
        assert_eq!(mr.first_workspace().and_then(|ws| ws.workspace_root()).map(ridx_format::canonicalize_best_effort), Some(root.clone()), "{form}");
        assert!(mr.roots().any(|r| r == root), "{form}: bound to its workspace");
        let reindex = Reindexer::new();
        reindex.fail_for_test(&root, "ridx index failed: a newer build failed");
        assert!(index_failed(&references(&root, 1, None), &mr, &reindex).is_none(), "{form}: the index loaded answers");
        assert!(mr.remove_root(&opened), "{form}: removed by the place it was opened by");
        assert!(mr.is_empty(), "{form}");
    }
}

/// Review of 6b8ee66c: removing a workspace kept inside another one's directories (`A/target`, a package of its own)
/// removed `A` too, whose shards lie under `A/target`.
#[test]
fn test_removing_one_root_keeps_another_whose_shards_lie_under_it() {
    let dir = tempfile::tempdir().unwrap();
    let outer = ridx_format::canonicalize_best_effort(dir.path());
    let inner = outer.join("target");
    package(&outer);
    publish_index(&outer);
    package(&inner);
    publish_index(&inner);
    let mut mr = MultiRootWorkspace::new();
    assert!(mr.add_root(outer.clone()));
    assert!(mr.add_root(inner.clone()));
    assert_eq!(mr.len(), 2);
    assert!(mr.remove_root(&inner));
    assert_eq!(mr.roots().collect::<Vec<_>>(), vec![outer.as_path()], "only the root removed goes");
}

/// Review of f3de5a56: roots and the paths indexes were opened by are one namespace. `A`'s index kept at `X` is bound
/// to `A` with the alias `X`; an index kept at `Y` recording the workspace `X` would be the root `X`, and removing `X`
/// removed both. The second registration is refused, in either order.
#[test]
fn test_a_root_never_collides_with_another_roots_alias() {
    let dir = tempfile::tempdir().unwrap();
    let base = ridx_format::canonicalize_best_effort(dir.path());
    let (a, x, y) = (base.join("a"), base.join("x"), base.join("y"));
    package(&a);
    shard_in(&x.join("variants/dev"), &a);
    std::fs::write(x.join("ridx_manifest.json"), manifest(&a).to_string()).unwrap();
    shard_in(&y.join("variants/dev"), &x);
    std::fs::write(y.join("ridx_manifest.json"), manifest(&x).to_string()).unwrap();

    let mut mr = MultiRootWorkspace::new();
    assert!(mr.add_root(x.clone()));
    assert!(mr.roots().any(|r| r == a), "bound to the workspace it records");
    assert!(!mr.add_root(y.clone()), "its root would be the alias of another root");
    assert_eq!(mr.len(), 1);
    assert!(mr.remove_root(&x));
    assert!(mr.is_empty());

    let mut mr = MultiRootWorkspace::new();
    assert!(mr.add_root(y.clone()));
    assert!(mr.roots().any(|r| r == x));
    assert!(!mr.add_root(x.clone()), "a path that is a root is no alias of another");
    assert!(mr.remove_root(&x), "the root named exactly");
    assert!(mr.is_empty());
}

fn pull(file: &Path, id: u64, min_version: i64) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "textDocument/diagnostic", "params": { "textDocument": { "uri": format!("file://{}", file.display()) }, "minVersion": min_version } })
}

/// Review of 775998ea: a pull held while a nested folder holding its file was added has that workspace compile it, the
/// client not asking again.
#[test]
fn test_a_held_pull_follows_its_file_to_a_new_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let outer = ridx_format::canonicalize_best_effort(dir.path());
    package(&outer);
    publish_index(&outer);
    let nested = outer.join("nested");
    package(&nested);
    publish_index(&nested);
    let mut l = Loop::new(&outer);
    let file = nested.join("src/lib.rs");
    l.ov.open_document(&format!("file://{}", file.display()), &file.display().to_string(), 1, "pub fn a() {}\n".to_string());
    let mut out = Vec::new();
    assert!(l.intercept(pull(&file, 2, 1), &mut out).is_none(), "held: no session compiled it");
    assert!(l.session.is_wanted(&outer, &file) && !l.session.is_wanted(&nested, &file));

    let added = json!({ "jsonrpc": "2.0", "method": "workspace/didChangeWorkspaceFolders", "params": { "event": { "added": [{ "uri": format!("file://{}", nested.display()), "name": "n" }], "removed": [] } } });
    assert!(l.intercept(added, &mut out).is_none());
    let ready = release_waiting(&mut l.gate, &mut out, &mut l.lifecycle, &mut l.mr, &mut l.ov, &l.session, &l.cancelled).unwrap();
    assert!(ready.is_empty() && !l.gate.waiting.is_empty(), "still held");
    assert!(l.session.is_wanted(&nested, &file), "the nested workspace compiles it now");
    assert_eq!(super::super::dispatch::workspace_root_of(&l.mr, &l.lifecycle.reindex, &file), Some(nested.clone()));
    assert!(l.session.state_of(&nested).0, "a session of it is due");
}

/// Review of 775998ea: the document's `building` is of the workspace its diagnostics wait for, a nested one registered
/// without an index, not the loaded one enclosing it.
#[test]
fn test_the_documents_building_is_of_the_workspace_its_diagnostics_wait_for() {
    let dir = tempfile::tempdir().unwrap();
    let outer = ridx_format::canonicalize_best_effort(dir.path());
    package(&outer);
    publish_index(&outer);
    let nested = outer.join("nested");
    package(&nested);
    let mut l = Loop::new(&outer);
    l.lifecycle.reindex.fail_for_test(&nested, "ridx index failed: no driver");
    let file = nested.join("src/lib.rs");
    l.ov.open_document(&format!("file://{}", file.display()), &file.display().to_string(), 1, "pub fn a() {}\n".to_string());
    let mut out = Vec::new();
    assert!(l.intercept(pull(&file, 2, 1), &mut out).is_none());
    assert!(l.session.state_of(&nested).0 && !l.session.state_of(&outer).0, "the nested session is due");
    let status = json!({ "jsonrpc": "2.0", "id": 3, "method": "ridx/status", "params": { "textDocument": { "uri": format!("file://{}", file.display()) } } });
    let mut out = Vec::new();
    assert!(l.intercept(status, &mut out).is_none());
    let a = answers(&out);
    let result = &a.iter().find(|a| a["id"] == 3).expect("status answered")["result"];
    assert!(result.get("possiblePlaces").is_some_and(Value::is_null), "no answer left one out: {result}");
    let doc = &result["document"];
    assert_eq!(doc["diagnostics"]["state"], "pending");
    assert_eq!(doc["building"], true, "{doc}");
}
