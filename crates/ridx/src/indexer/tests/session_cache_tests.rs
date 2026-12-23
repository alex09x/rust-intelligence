/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue #97: rustc deletes an incremental cache whose compile had other arguments, as far as it tracks them, and saves
//! none for a text with errors. A diagnostic pull took the cache the index had left that way, and every pull of a crate
//! compiled it from nothing until its text had no error.

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::session::build_session_index;
use std::path::Path;

/// The dependency graphs of the caches under `dir`: `<crate>-<id>/s-<time>-<hash>/dep-graph.bin`.
fn dep_graphs(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            dep_graphs(&path, found);
        } else if path.file_name().is_some_and(|n| n == "dep-graph.bin") {
            found.push(path);
        }
    }
}

#[test]
fn test_a_session_with_errors_leaves_the_cache_of_the_index() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let _incremental = EnvGuard::set("CARGO_INCREMENTAL", "1");
    let dir = new_test_dir("ridx_session_cache");
    let root = dir.0.canonicalize().unwrap();
    let (ws, cas) = (root.join("ws"), root.join("cas"));
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"derives\"]\nresolver = \"2\"\n");
    write(&ws, "app/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nderives = { path = \"../derives\" }\n");
    write(&ws, "app/build.rs", "fn main() {}\n");
    write(&ws, "app/src/lib.rs", "pub fn app() -> u32 {\n    1\n}\n");
    write(&ws, "derives/Cargo.toml", "[package]\nname = \"derives\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nproc-macro = true\n");
    write(&ws, "derives/src/lib.rs", "#[proc_macro]\npub fn nothing(_: proc_macro::TokenStream) -> proc_macro::TokenStream {\n    Default::default()\n}\n");
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index");
    let mut kept = Vec::new();
    dep_graphs(&ws.join("target"), &mut kept);

    let _cas = EnvGuard::set("RIDX_CACHE_DIR", &cas);
    let mut gone = Vec::new();
    for file in ["app/src/lib.rs", "app/build.rs", "derives/src/lib.rs"] {
        let source = ws.join(file);
        let text = fs::read_to_string(&source).unwrap() + "fn broken() -> u32 {\n    \"text\"\n}\n";
        let session = build_session_index(&ws, &ws.join("target/ridx/sessions/1-1"), &[(source, text)]).expect("session");
        let errors = session.report.messages.iter().filter(|m| m["code"]["code"] == "E0308").count();
        assert!(errors > 0, "{file}: the buffer's error is reported: {:?}", session.report);
        gone.extend(kept.iter().filter(|p| !p.is_file()).map(|p| (file, p.clone())));
    }
    assert!(gone.is_empty(), "of {kept:#?}, gone after the session of a file: {gone:#?}");
    assert!(["app-", "build_script_build-", "derives-"].iter().all(|krate| kept.iter().any(|p| p.to_string_lossy().contains(krate))), "{kept:#?}");
}
