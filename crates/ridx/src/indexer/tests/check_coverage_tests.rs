/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A check that fails can still leave every target indexed: the crate with errors as it is, the crates behind it with
//! their last index. Only a check Cargo finished without an error let the fast path take the next edit, and on a
//! workspace with a crate that never builds on the platform every save went through Cargo (20 to 40 s each).

use super::failed_build_tests::{index_opts, shard_defs, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use std::path::Path;

const BROKEN: &str = "pub fn util() -> u32 { \"text\" }\n";

/// `util`, and `app` on top of it.
fn workspace(ws: &Path, util_lib: &str) {
    write(ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"util\"]\nresolver = \"2\"\n");
    write(ws, "util/Cargo.toml", "[package]\nname = \"util\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(ws, "util/src/lib.rs", util_lib);
    write(ws, "app/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nutil = { path = \"../util\" }\n");
    write(ws, "app/src/lib.rs", "pub fn app() -> u32 { util::util() }\n");
}

/// Whether the published manifest says every target of `variant` is indexed.
fn complete(variant: &Path) -> bool {
    let manifest = variant.parent().and_then(Path::parent).unwrap().join("ridx_manifest.json");
    serde_json::from_slice::<serde_json::Value>(&fs::read(manifest).unwrap()).unwrap()["complete"] == true
}

#[test]
fn test_a_check_that_indexed_every_target_lets_the_fast_path_take_the_next_edit() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_check_coverage");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    workspace(&ws, "pub fn util() -> u32 { 1 }\n");
    let opts = || index_opts(&ws, &cas, &driver);
    try_run_indexing(opts()).expect("lockfile run");
    assert!(complete(&try_run_indexing(opts()).expect("first index").variant_out_dir));

    // A manifest edit goes to Cargo, which stops on `util`'s error: the driver indexes `util` as it is, and `app`, left
    // out behind it, keeps its last index.
    write(&ws, "util/Cargo.toml", "[package]\nname = \"util\"\nversion = \"0.1.0\"\nedition = \"2021\"\ndescription = \"edited\"\n");
    write(&ws, "util/src/lib.rs", BROKEN);
    let failed = try_run_indexing(opts()).expect("a check with errors").variant_out_dir;
    assert!(shard_defs(&failed, "app").is_some_and(|d| d.iter().any(|d| d == "app")), "app keeps its last index");
    assert!(complete(&failed), "every target has its index");

    write(&ws, "util/src/lib.rs", &format!("{BROKEN}pub fn since() {{}}\n"));
    let next = try_run_indexing(opts()).expect("the next edit").variant_out_dir;
    assert!(ws.join("target/ridx-direct/deps").is_dir(), "compiled on the fast path");
    assert!(shard_defs(&next, "util").is_some_and(|d| d.iter().any(|d| d == "since")), "the edit is indexed");
}

#[test]
fn test_a_check_that_left_a_target_unindexed_goes_to_cargo_again() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_check_coverage_missing");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    // `app` was never indexed: `util` had its error from the start.
    workspace(&ws, BROKEN);
    let opts = || index_opts(&ws, &cas, &driver);
    let _ = try_run_indexing(opts());
    let variant = try_run_indexing(opts()).expect("util is indexed as it is").variant_out_dir;
    assert!(shard_defs(&variant, "app").is_none(), "app has no index");
    assert!(!complete(&variant), "the fast path leaves the next edit to Cargo");
}
