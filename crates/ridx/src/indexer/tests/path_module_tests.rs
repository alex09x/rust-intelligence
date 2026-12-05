/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A module a crate includes by `#[path]` from outside its package's directory, as BTCR's `bot-core` includes all of
//! `src/` (`#[path = "../../../src/api2/mod.rs"]`). The driver hashed only the files under the package's directory, so
//! an edit of such a module was "up to date" on the fast path, and a Cargo build of it was a cache hit for the shard
//! before: in Zed, go to definition found the function at its old line, no longer its name, and gave nothing.

use super::failed_build_tests::{index_opts, shard_defs, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;

#[test]
fn test_an_edit_of_a_module_from_outside_the_package_is_indexed() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_path_module");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n");
    write(&ws, "app/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&ws, "app/build.rs", "fn main() {}\n");
    write(&ws, "app/src/lib.rs", "#[path = \"../../shared/api.rs\"]\npub mod api;\n");
    write(&ws, "shared/api.rs", "pub fn first() {}\n");
    let opts = || index_opts(&ws, &cas, &driver);
    // The first run writes `Cargo.lock`, which names the variant: the second one stands for the workspace as it is.
    try_run_indexing(opts()).expect("lockfile run");
    let first = try_run_indexing(opts()).expect("first index");
    assert!(shard_defs(&first.variant_out_dir, "app").expect("app indexed").iter().any(|d| d == "first"));

    // The fast path: only the module changed.
    write(&ws, "shared/api.rs", "pub fn first() {}\npub fn added_later() {}\n");
    let second = try_run_indexing(opts()).expect("second index");
    let app = shard_defs(&second.variant_out_dir, "app").expect("app indexed");
    assert!(app.iter().any(|d| d == "added_later"), "the edit is indexed: {app:?}");

    // Through Cargo (a build script changed), which compiles the crate again with the same unit key.
    write(&ws, "app/build.rs", "// edited\nfn main() {}\n");
    write(&ws, "shared/api.rs", "pub fn first() {}\npub fn added_later() {}\npub fn through_cargo() {}\n");
    let third = try_run_indexing(opts()).expect("third index");
    assert_eq!(third.variant_out_dir, first.variant_out_dir, "the same variant is reindexed in place");
    let app = shard_defs(&third.variant_out_dir, "app").expect("app indexed");
    assert!(app.iter().any(|d| d == "through_cargo"), "the shard is written anew: {app:?}");
}
