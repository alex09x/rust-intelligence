/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A reindex in which a crate does not build keeps that crate in the index: an invalidated crate whose dependency's
//! build script fails (a `cmake` missing from the `PATH` the editor started the server with) keeps its last good
//! shards instead of dropping out, and with it every hover and definition in its files.

use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::{IndexBuilder, IndexOptions};
use ridx_format::IndexReader;
use std::path::Path;

pub(super) fn shard_defs(variant: &Path, krate: &str) -> Option<Vec<String>> {
    let shard = fs::read_dir(variant)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "ridx") && p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.rsplit_once('-').is_some_and(|(c, _)| c == krate)))?;
    let r = IndexReader::open(&shard).ok()?;
    Some(r.definitions().iter().map(|d| r.get_str(d.name_offset()).to_string()).collect())
}

pub(crate) fn write(ws: &Path, rel: &str, text: &str) {
    let p = ws.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

pub(crate) fn index_opts(ws: &Path, cas: &Path, driver: &Path) -> IndexOptions {
    IndexOptions {
        path: ws.to_path_buf(),
        out_dir_opt: None,
        package: None,
        release: false,
        features: None,
        no_default_features: false,
        all_features: false,
        target: None,
        cache_dir: Some(cas.to_path_buf()),
        driver_bin: Some(driver.to_path_buf()),
        capture_child_output: true,
        builder: Some(IndexBuilder::Cargo),
    }
}

/// `native`, whose build script fails while `native/fail` exists, and `app` on top of it.
pub(super) fn write_native_and_app(ws: &Path, app_lib: &str) {
    write(ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"native\"]\nresolver = \"2\"\n");
    write(ws, "native/Cargo.toml", "[package]\nname = \"native\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(
        ws,
        "native/build.rs",
        "fn main() {\n    println!(\"cargo:rerun-if-changed=fail\");\n    if std::path::Path::new(\"fail\").exists() {\n        panic!(\"no cmake\");\n    }\n}\n",
    );
    write(ws, "native/src/lib.rs", "pub fn native_api() -> u32 { 1 }\n");
    write(ws, "app/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nnative = { path = \"../native\" }\n");
    write(ws, "app/src/lib.rs", app_lib);
}

/// A server that opened the index while a crate was missing from it (it did not build) takes the crate, once it
/// builds, as the workspace crate it is: its references are searched, as a server opening the index anew does.
#[test]
fn test_a_crate_that_appears_on_reload_is_a_workspace_crate() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_reload_appears");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write_native_and_app(&ws, "pub struct Loader { n: u32 }\nimpl Loader {\n    pub fn run(&mut self) -> u32 { self.finish(1) + native::native_api() }\n    fn finish(&mut self, x: u32) -> u32 { self.n + x }\n}\n");
    write(&ws, "native/fail", "");
    let _ = try_run_indexing(index_opts(&ws, &cas, &driver));
    let mut index = ridx_format::WorkspaceIndex::open(&ws).expect("index opens");
    let lib = ws.join("app/src/lib.rs").display().to_string();
    assert!(index.find_references_at(&lib, 4, 9).is_none_or(|r| r.references.len() < 2), "app is not indexed yet");

    fs::remove_file(ws.join("native/fail")).unwrap();
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("app builds");
    assert!(index.reload_manifest_if_modified().expect("reload"), "the new manifest is picked up");
    let refs = index.find_references_at(&lib, 4, 9).expect("references of `finish`");
    let lines: Vec<u32> = refs.references.iter().map(|r| r.span.start_line).collect();
    assert!(lines.contains(&3), "the call in `run` is found: {lines:?}");
}

#[test]
fn test_a_crate_that_cannot_be_rebuilt_keeps_its_last_good_index() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_failed_build");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"native\", \"pm\"]\nresolver = \"2\"\n");
    // `native` builds through a script, which fails while `native/fail` exists.
    write(&ws, "native/Cargo.toml", "[package]\nname = \"native\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(
        &ws,
        "native/build.rs",
        "fn main() {\n    println!(\"cargo:rerun-if-changed=fail\");\n    if std::path::Path::new(\"fail\").exists() {\n        panic!(\"is `cmake` not installed?\");\n    }\n}\n",
    );
    write(&ws, "native/src/lib.rs", "pub fn native_api() -> u32 { 1 }\n");
    // A proc-macro crate: an edit of it is indexed through Cargo, never on the direct path.
    write(&ws, "pm/Cargo.toml", "[package]\nname = \"pm\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nproc-macro = true\n");
    write(&ws, "pm/src/lib.rs", "use proc_macro::TokenStream;\n#[proc_macro]\npub fn noop(_: TokenStream) -> TokenStream { TokenStream::new() }\n");
    write(
        &ws,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nnative = { path = \"../native\" }\npm = { path = \"../pm\" }\n",
    );
    write(&ws, "app/src/lib.rs", "pm::noop!();\npub fn app_api() -> u32 { native::native_api() }\n");
    let opts = || index_opts(&ws, &cas, &driver);
    // The first run writes `Cargo.lock`, which names the variant: the second one stands for the workspace as it is.
    try_run_indexing(opts()).expect("lockfile run");
    let first = try_run_indexing(opts()).expect("first index");
    assert!(shard_defs(&first.variant_out_dir, "app").expect("app indexed").iter().any(|d| d == "app_api"));

    // `pm` is edited, which invalidates `app`; `native` no longer builds, so neither does `app`.
    write(&ws, "native/fail", "");
    write(&ws, "pm/src/lib.rs", "use proc_macro::TokenStream;\n#[proc_macro]\npub fn noop(_: TokenStream) -> TokenStream { TokenStream::new() }\npub(crate) fn edited() {}\n");
    let second = try_run_indexing(opts()).expect("a crate that did not build does not fail the run");
    assert_eq!(second.variant_out_dir, first.variant_out_dir, "the same variant is reindexed in place");
    let app = shard_defs(&second.variant_out_dir, "app").expect("app keeps its last good shard");
    assert!(app.iter().any(|d| d == "app_api"), "{app:?}");
    assert!(shard_defs(&second.variant_out_dir, "pm").is_some_and(|d| d.iter().any(|d| d == "edited")), "pm built anew");
    assert!(!second.variant_out_dir.join(crate::indexer::last_good::STALE_DIR).exists(), "the set-aside shards are cleaned up");

    // Once `native` builds again, so does `app`.
    fs::remove_file(ws.join("native/fail")).unwrap();
    write(&ws, "app/src/lib.rs", "pm::noop!();\npub fn app_api() -> u32 { native::native_api() }\npub fn typed_since() {}\n");
    let third = try_run_indexing(opts()).expect("third index");
    let app = shard_defs(&third.variant_out_dir, "app").expect("app indexed");
    assert!(app.iter().any(|d| d == "typed_since"), "{app:?}");
}

/// Cargo compiles nothing then. The run ended well, said that it had indexed the workspace, and published the index of before as a new one.
#[test]
fn test_a_run_whose_manifests_cannot_be_read_fails_and_leaves_the_index() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_broken_manifest");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write_native_and_app(&ws, "pub fn app_api() -> u32 { native::native_api() }\n");
    let opts = || index_opts(&ws, &cas, &driver);
    let first = try_run_indexing(opts()).expect("first index");
    let state = || (fs::read(ws.join("target/ridx/ridx_manifest.json")).unwrap(), shard_defs(&first.variant_out_dir, "app"), shard_defs(&first.variant_out_dir, "native"));
    let before = state();

    let manifest = fs::read_to_string(ws.join("app/Cargo.toml")).unwrap();
    write(&ws, "app/src/lib.rs", "pub fn app_api() -> u32 { native::native_api() }\npub fn typed_since() {}\n");
    for (broken, reason) in [("[package\n".to_string(), "app/Cargo.toml:1:9"), (manifest.replace("../native", "../none"), "failed to load manifest for dependency `native`")] {
        write(&ws, "app/Cargo.toml", &broken);
        let error = try_run_indexing(opts()).expect_err("nothing was compiled").replace('\\', "/");
        assert!(error.contains(reason), "{error}");
        assert!(state() == before, "the index is the one of before");
    }
    write(&ws, "app/Cargo.toml", &manifest);
    // A feature that no package has.
    let error = try_run_indexing(IndexOptions { features: Some("app/none".into()), ..opts() }).expect_err("nothing was compiled");
    assert!(error.contains("none") && state() == before, "{error}");
    let now = try_run_indexing(opts()).expect("index of the manifests as they were");
    assert!(shard_defs(&now.variant_out_dir, "app").is_some_and(|defs| defs.iter().any(|name| name == "typed_since")));
}

/// `rust-version = "1.100.1"` and a driver with 1.100.0: Cargo refused to compile it, and there was no index (issue #119).
#[test]
fn test_a_package_that_asks_for_a_newer_compiler_is_indexed() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_rust_version");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    let manifest =
        |version: &str, more: &str| format!("[package]\nname = \"newer\"\nversion = \"{version}\"\nedition = \"2021\"\nrust-version = \"1.999.1\"\n[features]\nextra = []\n{more}");
    let example = "[[example]]\nname = \"behind\"\nrequired-features = [\"extra\"]\n";
    write(&ws, "Cargo.toml", &manifest("0.1.0", example));
    write(&ws, "src/lib.rs", "pub fn first() {}\n");
    write(&ws, "examples/behind.rs", "fn main() {\n    newer::first();\n}\n");
    let opts = || index_opts(&ws, &cas, &driver);
    let names = |variant: &Path| (shard_defs(variant, "newer").unwrap_or_default(), shard_defs(variant, "behind").is_some());
    let has = |(names, behind): (Vec<String>, bool), name: &str| behind && names.iter().any(|known| known == name);
    let index = try_run_indexing(opts()).expect("index");
    assert!(has(names(&index.variant_out_dir), "first"));
    // A manifest that changed takes the next run to Cargo again.
    write(&ws, "Cargo.toml", &manifest("0.1.1", example));
    write(&ws, "src/lib.rs", "pub fn first() {}\npub fn second() {}\n");
    let index = try_run_indexing(opts()).expect("index");
    assert!(has(names(&index.variant_out_dir), "second"));
    // The plan that tells whether a check with an error left a target out. Without it each save runs the whole check.
    fs::remove_dir_all(ws.join("examples")).unwrap();
    write(&ws, "Cargo.toml", &manifest("0.1.2", ""));
    write(&ws, "src/lib.rs", "pub fn first() {}\npub fn third() -> u32 {\n    \"\"\n}\n");
    let index = try_run_indexing(opts()).expect("index");
    assert!(names(&index.variant_out_dir).0.iter().any(|name| name == "third"));
    let published: serde_json::Value = serde_json::from_slice(&fs::read(ws.join("target/ridx/ridx_manifest.json")).unwrap()).unwrap();
    assert_eq!(published["complete"], true, "{published}");
}
