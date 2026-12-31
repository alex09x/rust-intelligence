/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::index_failed_tests::{answers, package, publish_index, Loop};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

/// What the status says of the one root of the session: whether it has an index, and what is not in it.
fn told(session: &mut Loop) -> (Value, Value) {
    let mut out = Vec::new();
    assert!(session.intercept(json!({ "jsonrpc": "2.0", "id": 7, "method": "ridx/status", "params": {} }), &mut out).is_none());
    let root = answers(&out).into_iter().find(|answer| answer["id"] == 7).expect("answered")["result"]["roots"][0].clone();
    (root["indexed"].clone(), root["notIndexed"].clone())
}

/// Publishes the next index of `root`: the variant `id`, with `list` for what is not in it.
fn publish(root: &Path, id: &str, generation: u64, list: &Value) {
    let (dir, path) = (root.join("target/ridx/variants"), root.join("target/ridx/ridx_manifest.json"));
    if !dir.join(id).is_dir() {
        fs::create_dir_all(dir.join(id).join(".deps")).unwrap();
        for file in ["w.ridx", ".deps/w.json"] {
            fs::copy(dir.join("dev").join(file), dir.join(id).join(file)).unwrap();
        }
    }
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["active_variant_id"] = json!(id);
    manifest["variant_dir"] = json!(format!("variants/{id}"));
    manifest["generation"] = json!(generation);
    manifest["not_indexed"] = list.clone();
    fs::write(&path, manifest.to_string()).unwrap();
}

/// A file that was reported counts at once. It is read on another thread (prod-code, m=28935).
#[test]
fn a_reported_file_is_pending_right_away() {
    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    package(&root);
    publish_index(&root);
    let mut session = Loop::new(&root);
    let pending = |session: &mut Loop| {
        let mut out = Vec::new();
        assert!(session.intercept(json!({ "jsonrpc": "2.0", "id": 7, "method": "ridx/status", "params": {} }), &mut out).is_none());
        answers(&out).into_iter().find(|answer| answer["id"] == 7).expect("answered")["result"]["roots"][0]["pendingChanges"].clone()
    };
    assert_eq!(pending(&mut session), json!(false));
    let batch = session.lifecycle.reindex.receive([root].into());
    assert_eq!(pending(&mut session), json!(true));
    // Another root of the session has nothing to wait for.
    assert!(!session.lifecycle.reindex.receiving_changes(Some(Path::new("/elsewhere"))));
    drop(batch);
    assert_eq!(pending(&mut session), json!(false));
}

/// The list is that of the index which answers (issue #156).
#[test]
fn the_status_names_the_targets_the_loaded_index_does_not_have() {
    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    package(&root);
    let mut session = Loop::new(&root);
    assert_eq!(told(&mut session), (json!(false), Value::Null), "no index");
    publish_index(&root);
    assert_eq!(told(&mut session), (json!(true), Value::Null), "one of an earlier version");
    let list = |target: &str| json!([{ "package": "w", "target": target, "kind": "test", "tests": false, "reason": "dependency", "needs": ["base"] }]);
    // The next index of the same configuration, then one of another, each time with a new list.
    for (generation, id, list) in [(1, "dev", list("one")), (2, "dev", list("two")), (3, "other", list("three")), (4, "other", json!([])), (5, "dev", list("four"))] {
        publish(&root, id, generation, &list);
        assert_eq!(told(&mut session), (json!(true), list.clone()), "{id} {generation}");
        // A server that starts now has the same.
        assert_eq!(told(&mut Loop::new(&root)), (json!(true), list), "{id} {generation}");
    }
}

/// The counts are those of the loaded index (restored units with a key, all dependency shards); with no restore metadata and
/// no `RIDX_MITTS_RESTORE=1` the answer has no `dependencyReuse`.
#[test]
fn dependency_reuse_is_told_for_the_loaded_index_only_when_there_is_something_to_tell() {
    use ridx_format::DependencyReuse;
    assert_eq!(super::dependency_reuse(DependencyReuse { restored: 0, total: 3 }, false), None);
    assert_eq!(super::dependency_reuse(DependencyReuse { restored: 0, total: 3 }, true), Some(json!({ "restored": 0, "total": 3 })));
    assert_eq!(super::dependency_reuse(DependencyReuse { restored: 2, total: 3 }, false), Some(json!({ "restored": 2, "total": 3 })));

    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    package(&root);
    publish_index(&root);
    let mut session = Loop::new(&root);
    let reuse = |session: &mut Loop| {
        let mut out = Vec::new();
        assert!(session.intercept(json!({ "jsonrpc": "2.0", "id": 7, "method": "ridx/status", "params": {} }), &mut out).is_none());
        answers(&out).into_iter().find(|answer| answer["id"] == 7).expect("answered")["result"]["roots"][0]["dependencyReuse"].clone()
    };
    if std::env::var("RIDX_MITTS_RESTORE").is_err() {
        assert_eq!(reuse(&mut session), Value::Null, "no restore metadata");
    }
    let path = root.join("target/ridx/ridx_manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["dependency_shards"] = json!([
        { "name": "a", "unit_key": "a-1", "object_path": "/none", "is_dependency": true, "restored": true, "restore_key": "k" },
        { "name": "b", "unit_key": "b-1", "object_path": "/none", "is_dependency": true },
    ]);
    fs::write(&path, manifest.to_string()).unwrap();
    assert_eq!(reuse(&mut session), json!({ "restored": 1, "total": 2 }));
    assert_eq!(reuse(&mut Loop::new(&root)), json!({ "restored": 1, "total": 2 }), "a server that starts now");
}
