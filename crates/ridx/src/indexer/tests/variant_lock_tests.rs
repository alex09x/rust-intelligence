/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An edit of a member's dependencies changes Cargo.lock, which names the variant. The run named the variant from the
//! lock it read before `cargo metadata` rewrote it, so the run after it computed another variant and built everything
//! again: on the owner's BTCR one edit of `crates/bot-core/Cargo.toml` made two new variants, a minute of Cargo each.

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;

#[test]
fn test_a_dependency_edit_is_indexed_into_the_variant_its_lock_names() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_variant_lock");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"util\"]\nresolver = \"2\"\n");
    let package = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&ws, "app/Cargo.toml", &package("app"));
    write(&ws, "app/src/lib.rs", "pub fn app() {}\n");
    write(&ws, "util/Cargo.toml", &package("util"));
    write(&ws, "util/src/lib.rs", "pub fn util() {}\n");
    let opts = || index_opts(&ws, &cas, &driver);
    // The first run writes Cargo.lock; from the second on the workspace is as it stands.
    try_run_indexing(opts()).expect("lockfile run");
    let before = try_run_indexing(opts()).expect("first index");

    write(&ws, "app/Cargo.toml", &format!("{}\n[dependencies]\nutil = {{ path = \"../util\" }}\n", package("app")));
    write(&ws, "app/src/lib.rs", "pub fn app() { util::util() }\n");
    let edited = try_run_indexing(opts()).expect("index after the edit");
    let again = try_run_indexing(opts()).expect("index once more");
    assert_ne!(edited.variant_out_dir, before.variant_out_dir, "a dependency edit is another variant");
    assert_eq!(again.variant_out_dir, edited.variant_out_dir, "the run after it finds the variant this state names");
}
