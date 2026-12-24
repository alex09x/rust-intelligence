/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A sidecar that lists an own source without its hash. Drivers up to 0.3.22 hashed only the files under the package's
//! directory; BTCR's `bot-core` includes all of `src/` by `#[path = "../../../src/…"]`, and its sidecars hash only
//! `lib.rs`. On the Cargo path such a sidecar matched whatever `src/` held: Cargo took the crate for fresh, and the
//! shard the old driver kept through the last edit stayed, with go to definition pointing at the old lines.

use super::*;
use crate::indexer::feature_graph::{ResolvedFeatureGraph, ResolvedPackageNode};
use crate::indexer::seeding::seed_unaffected_and_prune_invalidated;
use std::collections::{BTreeMap, BTreeSet};

const TGT: &str = "x86_64-unknown-linux-gnu";

#[test]
fn test_a_sidecar_without_the_hash_of_an_own_source_is_checked_again() {
    let _lock = lock_indexer_test();
    let dir = new_test_dir("ridx_seed_own_sources");
    let root = dir.0.canonicalize().unwrap();
    let (pkg, base_out) = (root.join("pkg"), root.join("out"));
    let (prev, cur) = (base_out.join("variants/v_prev"), base_out.join("variants/v_cur"));
    for d in [pkg.join("src"), root.join("shared"), prev.join(".deps"), cur.clone()] {
        fs::create_dir_all(d).unwrap();
    }
    let (lib, shared) = (pkg.join("src/lib.rs"), root.join("shared/api.rs"));
    fs::write(&lib, "#[path = \"../../shared/api.rs\"]\npub mod api;\n").unwrap();
    fs::write(&shared, "pub fn first() {}\n").unwrap();
    // The shard after the sources: a file newer than it counts as one added since that build.
    let shard = prev.join("pkg-1.ridx");
    fs::write(&shard, b"ridx-stub").unwrap();
    let vm = serde_json::json!({
        "version": "2.0", "format_version": ridx_format::CURRENT_FORMAT_VERSION, "generation": 1,
        "driver_toolchain": crate::indexer::cargo::driver_toolchain(), "extractor_revision": ridx_format::EXTRACTOR_REVISION,
        "active_variant_id": "v_prev", "variant_dir": "variants/v_prev", "profile": "dev",
        "target": serde_json::Value::Null, "crate_features": { "pkg": [] }
    });
    fs::write(prev.join("variant_manifest.json"), serde_json::to_vec(&vm).unwrap()).unwrap();
    let hash = |p: &std::path::Path| ridx_format::normalized_source_hash(&fs::read(p).unwrap());
    let mut sidecar = serde_json::json!({
        "name": "pkg", "version": "0.1.0", "source_root": pkg.display().to_string(), "object_path": shard.display().to_string(),
        "is_dependency": false, "target": TGT, "enabled_features": [],
        "file_hashes": { lib.display().to_string(): hash(&lib) },
        "own_sources": [lib.display().to_string(), shared.display().to_string()],
    });
    fs::write(prev.join(".deps/pkg-1.json"), serde_json::to_vec(&sidecar).unwrap()).unwrap();

    let node = ResolvedPackageNode {
        id: "pkg".into(),
        name: "pkg".into(),
        crate_name: "pkg".into(),
        version: "0.1.0".into(),
        feature_key: "pkg".into(),
        manifest_dir: pkg.clone(),
        is_workspace_member: true,
        enabled_features: vec![],
        normal_or_build_deps: vec![],
        all_deps: vec![],
        feature_activated_deps: vec![],
        build_deps: vec![],
        targets: vec![],
    };
    let graph = ResolvedFeatureGraph {
        effective_target: TGT.into(),
        host_triple: Some(TGT.into()),
        nodes: BTreeMap::from([("pkg".to_string(), node)]),
        active_ids: BTreeSet::from(["pkg".to_string()]),
        crate_features: BTreeMap::from([("pkg".to_string(), vec![])]),
    };
    let seed = || seed_unaffected_and_prune_invalidated(&graph, &base_out, &cur, Some(&prev), &root.join("cargo_tgt"), "dev", None);
    let s = seed();
    assert!(s.invalidated_pkg_ids.contains("pkg"), "the module's text is not known: {s:?}");

    sidecar["file_hashes"][shared.display().to_string()] = hash(&shared).into();
    fs::write(prev.join(".deps/pkg-1.json"), serde_json::to_vec(&sidecar).unwrap()).unwrap();
    let s = seed();
    assert!(s.seeded_pkg_ids.contains("pkg"), "with its hash recorded and unchanged: {s:?}");

    // An older driver listed no own sources at all, and hashed `lib.rs` alone: it was seeded into every new variant
    // next to the unit Cargo built, with the definitions of a text months old.
    sidecar.as_object_mut().unwrap().remove("own_sources");
    sidecar["file_hashes"] = serde_json::json!({ lib.display().to_string(): hash(&lib) });
    fs::write(prev.join(".deps/pkg-1.json"), serde_json::to_vec(&sidecar).unwrap()).unwrap();
    fs::remove_dir_all(&cur).unwrap();
    fs::create_dir_all(&cur).unwrap();
    let s = seed();
    assert!(s.invalidated_pkg_ids.contains("pkg"), "what it read is not known: {s:?}");
}
