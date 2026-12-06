/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Seeding a variant that already has a shard of the same name, as the published variant has when a run indexes it
//! again. `fs::copy` onto that shard truncated the very file a running server had mapped, and the server's next read of
//! it was `SIGBUS`: the owner's Zed lost its server for BTCR in the middle of a reindex.

use super::*;
use crate::indexer::feature_seed::copy_seeded_group;
use serde_json::json;

#[test]
fn test_seeding_replaces_a_shard_and_never_rewrites_it_in_place() {
    let dir = new_test_dir("ridx_seed_replace");
    let (older, current) = (dir.0.join("variants/older"), dir.0.join("variants/current"));
    for d in [older.join(".deps"), current.join(".deps")] {
        fs::create_dir_all(d).unwrap();
    }
    let (src, dst) = (older.join("app-1.ridx"), current.join("app-1.ridx"));
    fs::write(&src, b"the shard of the older variant").unwrap();
    fs::write(&dst, vec![7u8; 4096]).unwrap();
    // What a server reading the published variant holds: the file as it was, open (mapped, in the server).
    let held = fs::File::open(&dst).unwrap();
    let sidecar = older.join(".deps/app-1.json");
    let val = json!({ "name": "app", "is_dependency": false, "object_path": src.display().to_string() });
    fs::write(&sidecar, val.to_string()).unwrap();

    assert!(copy_seeded_group(&[(older.clone(), sidecar, val)], &current, &current.join(".deps"), None));
    assert_eq!(fs::read(&dst).unwrap(), b"the shard of the older variant", "the seeded shard is in place");
    assert_eq!(held.metadata().unwrap().len(), 4096, "the file the server holds keeps all of its bytes");
    let seeded: serde_json::Value = serde_json::from_slice(&fs::read(current.join(".deps/app-1.json")).unwrap()).unwrap();
    assert_eq!(seeded["object_path"], json!(dst.display().to_string()));
    let leftovers: Vec<_> =
        [current.clone(), current.join(".deps")].iter().flat_map(|d| fs::read_dir(d).unwrap().flatten()).filter(|e| e.file_name().to_string_lossy().contains(".tmp.")).collect();
    assert!(leftovers.is_empty(), "no temporary file is left: {leftovers:?}");
}

/// Review of PR #23: a run stopped between writing a sidecar and renaming it leaves the hidden file behind, which a scan
/// of the sidecars must not read; a write never put in place leaves nothing.
#[test]
fn test_a_sidecar_being_written_is_not_a_sidecar() {
    use crate::indexer::replace_file::{is_sidecar, Staged};
    let dir = new_test_dir("ridx_staged_sidecar");
    let target = dir.0.join("app-1.json");
    let staged = Staged::write(&target, b"{}").unwrap();
    let pending: Vec<_> = fs::read_dir(&dir.0).unwrap().flatten().map(|e| e.path()).collect();
    assert_eq!(pending.len(), 1);
    assert!(!is_sidecar(&pending[0]), "{} is being written", pending[0].display());
    assert!(is_sidecar(&target));
    drop(staged);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0, "dropped before commit: nothing left");
    Staged::write(&target, b"{}").unwrap().commit().unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"{}");
}
