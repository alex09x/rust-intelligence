/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The libraries of an index may be deleted while the index stays: `target/ridx_cargo` takes gigabytes. A save then
//! published an index without the references that lead through them, and called it a success; a diagnostic pull
//! reported an error the text does not have.

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::session::{build_session_index, LIBRARIES_GONE};

#[test]
fn test_libraries_that_are_gone_are_built_again() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_lost_libraries");
    let root = dir.0.canonicalize().unwrap();
    let (ws, cas) = (root.join("ws"), root.join("cas"));
    let _cas = EnvGuard::set("RIDX_CACHE_DIR", &cas);
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"base\", \"mid\", \"top\"]\nresolver = \"2\"\n");
    for (name, dependency) in [("base", ""), ("mid", "base = { path = \"../base\" }\n"), ("top", "mid = { path = \"../mid\" }\n")] {
        write(&ws, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependency}"));
    }
    let (mid, top) = (ws.join("mid/src/lib.rs"), ws.join("top/src/lib.rs"));
    let mid_text = "pub fn mid() -> u32 {\n    base::base()\n}\n";
    let top_text = "pub fn top() -> u32 {\n    mid::mid()\n}\n";
    write(&ws, "base/src/lib.rs", "pub fn base() -> u32 {\n    1\n}\n");
    write(&ws, "mid/src/lib.rs", mid_text);
    write(&ws, "top/src/lib.rs", top_text);

    // Runs `ridx index`, and tells which crates use `mid::mid`.
    let users = || {
        let variant = try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index").variant_out_dir;
        let index = ridx_format::WorkspaceIndex::open(&variant).expect("open");
        let found = index.find_references_at(mid.to_str().unwrap(), 1, 8).expect("mid::mid");
        found.references.iter().map(|r| r.crate_name.to_string()).collect::<Vec<_>>()
    };
    let pull = |text: String| build_session_index(&ws, &ws.join("target/ridx/sessions/1-1"), &[(top.clone(), text)]);
    let libraries = ws.join("target/ridx_cargo");
    assert!(users().contains(&"top".to_string()));

    // `top` names the library of `mid` that Cargo built, then the one built without it: that one stays, and what it was
    // compiled against goes.
    for without_cargo in [false, true] {
        if without_cargo {
            fs::write(&mid, format!("{mid_text}pub fn since() {{}}\n")).unwrap();
            assert!(users().contains(&"top".to_string()));
            let mut built = fs::read_dir(ws.join("target/ridx-direct/deps")).unwrap().flatten();
            assert!(built.any(|file| file.file_name().to_string_lossy().starts_with("libmid")));
        }
        fs::remove_dir_all(&libraries).unwrap();
        let refused = pull(format!("{top_text}pub fn typed() {{}}\n"));
        assert_eq!(refused.map(|session| session.report.messages).unwrap_err(), LIBRARIES_GONE);
        assert!(users().contains(&"top".to_string()) && libraries.is_dir(), "the run after the pull builds them");
        let session = pull(format!("{top_text}pub fn typed() {{}}\n")).expect("session");
        assert!(session.report.messages.is_empty(), "{:?}", session.report.messages);

        fs::remove_dir_all(&libraries).unwrap();
        fs::write(&top, format!("{top_text}pub fn saved() -> bool {{\n    {without_cargo}\n}}\n")).unwrap();
        assert!(users().contains(&"top".to_string()), "a save loses the references of the crate");
        assert!(libraries.is_dir());
    }
}
