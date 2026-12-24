/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a variant keeps after a check, by unit: a package's lib that rebuilt must not take its failed bin's shard
//! along (both share the crate name), a dependency's sidecar set aside by the invalidation comes back when it did not
//! rebuild, and a superseded shard leaves with its sidecar.

use crate::indexer::last_good::{settle_after_check, Checked};
use crate::indexer::required_features::{SkippedTarget, SkippedTargets};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

fn sidecar(at: &Path, name: &str, kind: &str, root: &str, obj: &Path) {
    let j = serde_json::json!({ "name": name, "target_kind": kind, "source_root": root, "object_path": obj.display().to_string() });
    fs::write(at, j.to_string()).unwrap();
}

fn names(dir: &Path, ext: &str) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(ext)).collect();
    v.sort();
    v
}

/// prev/, cur/ (with .stale) and cas/ under a fresh root, with the state a check finds when it starts.
fn setup(tag: &str) -> (std::path::PathBuf, SystemTime) {
    let root = std::env::temp_dir().join(format!("ridx_last_good_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (prev, cur, cas) = (root.join("prev"), root.join("cur"), root.join("cas"));
    for d in [prev.join(".deps"), cur.join(".deps"), cur.join(".stale/.deps"), cas.clone()] {
        fs::create_dir_all(d).unwrap();
    }
    // The app's lib and bin were indexed; both were invalidated (their sidecars set aside), shards left in place.
    fs::write(cur.join("app-lib1.ridx"), b"old lib").unwrap();
    fs::write(cur.join("app-bin1.ridx"), b"old bin").unwrap();
    sidecar(&cur.join(".stale/.deps/app-lib1.json"), "app", "lib", "/ws/app", &cur.join("app-lib1.ridx"));
    sidecar(&cur.join(".stale/.deps/app-bin1.json"), "app", "bin", "/ws/app", &cur.join("app-bin1.ridx"));
    // A dependency, invalidated too: its object lives in the shared cache.
    fs::write(cas.join("dep.ridx"), b"dep").unwrap();
    sidecar(&cur.join(".stale/.deps/dep.json"), "dep", "lib", "/reg/dep-1.0", &cas.join("dep.ridx"));
    // A unit the previous variant has and this one never had.
    fs::write(prev.join("tests-aa.ridx"), b"prev").unwrap();
    sidecar(&prev.join(".deps/tests-aa.json"), "tests", "test", "/ws/app", &prev.join("tests-aa.ridx"));
    let started = SystemTime::now();
    std::thread::sleep(Duration::from_millis(30));
    // This check rebuilt the lib only, into a new shard.
    fs::write(cur.join("app-lib2.ridx"), b"new lib").unwrap();
    sidecar(&cur.join(".deps/app-lib2.json"), "app", "lib", "/ws/app", &cur.join("app-lib2.ridx"));
    (root, started)
}

#[test]
fn test_a_failed_check_keeps_each_unit_it_did_not_rebuild() {
    let (root, started) = setup("failed");
    let cur = root.join("cur");
    settle_after_check(&cur, &Checked::since(started, false), &SkippedTargets::default(), &cur.join(".stale"), Some(&root.join("prev")));
    assert_eq!(names(&cur, ".ridx"), ["app-bin1.ridx", "app-lib2.ridx", "tests-aa.ridx"], "the bin kept, the old lib gone, the prev unit adopted");
    assert_eq!(names(&cur.join(".deps"), ".json"), ["app-bin1.json", "app-lib2.json", "dep.json", "tests-aa.json"], "the dependency's sidecar is back");
    let adopted: serde_json::Value = serde_json::from_slice(&fs::read(cur.join(".deps/tests-aa.json")).unwrap()).unwrap();
    assert_eq!(adopted["object_path"], cur.join("tests-aa.ridx").display().to_string());
    assert_eq!(adopted["kept_from"], "prev", "its arguments are of another configuration (review of PR #24)");
    assert!(root.join("cas/dep.ridx").is_file(), "a dependency's object is never removed");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn test_a_check_that_succeeded_drops_what_it_superseded() {
    let (root, started) = setup("ok");
    let cur = root.join("cur");
    // An earlier lib sidecar still in .deps, superseded by the rebuild.
    fs::write(cur.join("app-lib0.ridx"), b"older").unwrap();
    sidecar(&cur.join(".deps/app-lib0.json"), "app", "lib", "/ws/app", &cur.join("app-lib0.ridx"));
    let old = SystemTime::now() - Duration::from_secs(60);
    fs::File::options().write(true).open(cur.join(".deps/app-lib0.json")).unwrap().set_modified(old).unwrap();
    settle_after_check(&cur, &Checked::since(started, true), &SkippedTargets::default(), &cur.join(".stale"), Some(&root.join("prev")));
    assert_eq!(names(&cur, ".ridx"), ["app-lib2.ridx"], "set-aside and superseded shards go, nothing adopted");
    assert_eq!(names(&cur.join(".deps"), ".json"), ["app-lib2.json"]);
    let _ = fs::remove_dir_all(&root);
}

/// The bin, which has the name of the library, and a test, both behind a feature.
fn left_out() -> SkippedTargets {
    let features = || vec!["cli".to_string()];
    let target = |name: &str, kind: &str| SkippedTarget {
        root: "/ws/app".into(),
        library: Some("app".into()),
        kind: kind.into(),
        name: name.into(),
        required: features(),
        off: features(),
        ..SkippedTarget::default()
    };
    SkippedTargets { targets: vec![target("app", "bin"), target("tests", "test")], ..Default::default() }
}

/// The library as the bin has it went when the check compiled the one without the feature.
#[test]
fn test_the_library_with_the_feature_of_a_program_is_a_unit_of_its_own() {
    let (root, started) = setup("library_behind");
    let cur = root.join("cur");
    let library = |at: &str, shard: &str| {
        fs::write(cur.join(shard), b"with cli").unwrap();
        let j = serde_json::json!({ "name": "app", "target_kind": "lib", "source_root": "/ws/app", "enabled_features": ["cli"], "object_path": cur.join(shard) });
        fs::write(cur.join(at), j.to_string()).unwrap();
    };
    library(".stale/.deps/app-cli1.json", "app-cli1.ridx");
    let settle = || settle_after_check(&cur, &Checked::since(started, true), &left_out(), &cur.join(".stale"), None);
    settle();
    assert_eq!(names(&cur, ".ridx"), ["app-bin1.ridx", "app-cli1.ridx", "app-lib2.ridx"], "and not the library of before");
    let kept: serde_json::Value = serde_json::from_slice(&fs::read(cur.join(".deps/app-cli1.json")).unwrap()).unwrap();
    assert_eq!(kept["kept_from"], "cur", "its own check may fail");
    // That check compiled it, under another name.
    library(".deps/app-cli2.json", "app-cli2.ridx");
    settle();
    assert_eq!(names(&cur, ".ridx"), ["app-bin1.ridx", "app-cli2.ridx", "app-lib2.ridx"]);
    let _ = fs::remove_dir_all(&root);
}

/// The check leaves out the bin, which has the name of the library, and a test: they need features. Their own check comes
/// next, and may fail.
#[test]
fn test_a_target_the_check_leaves_out_keeps_its_index() {
    let (root, started) = setup("left_out");
    let cur = root.join("cur");
    settle_after_check(&cur, &Checked::since(started, true), &left_out(), &cur.join(".stale"), Some(&root.join("prev")));
    assert_eq!(names(&cur, ".ridx"), ["app-bin1.ridx", "app-lib2.ridx", "tests-aa.ridx"]);
    assert_eq!(names(&cur.join(".deps"), ".json"), ["app-bin1.json", "app-lib2.json", "tests-aa.json"], "nothing else comes back");
    let from = |file: &str| serde_json::from_slice::<serde_json::Value>(&fs::read(cur.join(".deps").join(file)).unwrap()).unwrap()["kept_from"].clone();
    assert_eq!((from("app-bin1.json"), from("tests-aa.json")), ("cur".into(), "prev".into()), "the fast path leaves them as they are");
    let _ = fs::remove_dir_all(&root);
}

/// A unit kept from another configuration, seeded again into the variant by this run, is superseded when the check
/// rebuilds that unit. It stayed, and the fast path, finding it among the dependents of every edit of a shared crate,
/// sent each such save to Cargo (30 s), which rebuilt the unit and left the kept one again.
#[test]
fn test_a_kept_unit_written_during_the_run_goes_when_the_check_rebuilds_it() {
    let (root, started) = setup("kept");
    let cur = root.join("cur");
    fs::write(cur.join("app-bin0.ridx"), b"kept").unwrap();
    let j =
        serde_json::json!({ "name": "app", "target_kind": "bin", "source_root": "/ws/app", "object_path": cur.join("app-bin0.ridx").display().to_string(), "kept_from": "dev-0" });
    fs::write(cur.join(".deps/app-bin0.json"), j.to_string()).unwrap();
    fs::write(cur.join("app-bin2.ridx"), b"new bin").unwrap();
    sidecar(&cur.join(".deps/app-bin2.json"), "app", "bin", "/ws/app", &cur.join("app-bin2.ridx"));
    // Kept for a unit this check did not rebuild: it stays.
    fs::write(cur.join("ui-bin0.ridx"), b"kept ui").unwrap();
    let j =
        serde_json::json!({ "name": "ui", "target_kind": "bin", "source_root": "/ws/app", "object_path": cur.join("ui-bin0.ridx").display().to_string(), "kept_from": "dev-0" });
    fs::write(cur.join(".deps/ui-bin0.json"), j.to_string()).unwrap();
    settle_after_check(&cur, &Checked::since(started, true), &SkippedTargets::default(), &cur.join(".stale"), Some(&root.join("prev")));
    assert_eq!(names(&cur.join(".deps"), ".json"), ["app-bin2.json", "app-lib2.json", "ui-bin0.json"]);
    assert_eq!(names(&cur, ".ridx"), ["app-bin2.ridx", "app-lib2.ridx", "ui-bin0.ridx"]);
    let _ = fs::remove_dir_all(&root);
}
