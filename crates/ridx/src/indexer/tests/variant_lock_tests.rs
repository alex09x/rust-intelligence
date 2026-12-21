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
//! again: on a large workspace one edit of a member's `Cargo.toml` made two new variants, a minute of Cargo each.

use super::failed_build_tests::{index_opts, shard_defs, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::variant::compute_variant_id;

/// Review of PR #23: the variant active before the run stays the fallback of a crate that fails now, also when its name
/// is the one computed before `cargo metadata` rewrote the lock, as for a variant 0.3.24 published under a stale lock.
#[test]
fn test_a_crate_that_fails_after_the_lock_is_rewritten_keeps_its_shard() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_variant_lock_fallback");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"util\"]\nresolver = \"2\"\n");
    for name in ["app", "util"] {
        write(&ws, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"));
        write(&ws, &format!("{name}/src/lib.rs"), &format!("pub fn {name}() {{}}\n"));
    }
    let opts = || index_opts(&ws, &cas, &driver);
    try_run_indexing(opts()).expect("lockfile run");
    let published = try_run_indexing(opts()).expect("first index").variant_out_dir;

    // A lock `cargo metadata` rewrites (one line more), and the published variant under the name it gives.
    let lock = ws.join("Cargo.lock");
    fs::write(&lock, format!("{}\n", fs::read_to_string(&lock).unwrap())).unwrap();
    let stale = crate::indexer::no_build::scoped(&compute_variant_id("dev", None, None, None, false, false, &ws.join("Cargo.toml")));
    let base = published.parent().unwrap().parent().unwrap().to_path_buf();
    let stale_dir = base.join("variants").join(&stale);
    fs::rename(&published, &stale_dir).unwrap();
    for entry in fs::read_dir(stale_dir.join(".deps")).unwrap().flatten() {
        let text = fs::read_to_string(entry.path()).unwrap();
        // As JSON writes the path: a Windows one has its separators escaped.
        let json = |p: &std::path::Path| serde_json::to_string(p).unwrap().trim_matches('"').to_string();
        fs::write(entry.path(), text.replace(&json(&published), &json(&stale_dir))).unwrap();
    }
    let manifest = base.join("ridx_manifest.json");
    let mut m: serde_json::Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    m["variant_dir"] = format!("variants/{stale}").into();
    m["active_variant_id"] = stale.clone().into();
    fs::write(&manifest, m.to_string()).unwrap();

    // `app` no longer parses: the run writes no shard of it, and keeps the one of the variant active before.
    write(&ws, "app/src/lib.rs", "pub fn app( {\n");
    let now = try_run_indexing(opts()).expect("index with a crate that fails").variant_out_dir;
    assert_ne!(now, stale_dir, "the lock rewritten names another variant");
    let app = shard_defs(&now, "app").unwrap_or_default();
    assert!(app.iter().any(|d| d == "app"), "the last good shard of app: {app:?}");
}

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
