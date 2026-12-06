/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Ctrl+click in Zed on a name inside `expr?` that has no index of its own (a type of a dependency that did not build,
//! a method on it) went to `ControlFlow::Continue` in core: `?` desugars into a `match` whose `Continue` pattern spans
//! all of `expr?`, and that reference answered for every name in it without one.

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;

#[test]
fn test_a_name_inside_a_question_mark_expression_is_not_the_desugared_match() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_desugared_ref");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&ws, "Cargo.toml", "[package]\nname = \"w\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    // `missing` resolves to nothing: the crate is indexed with its errors, and these names have no reference.
    let line = "    let n = missing::Consumer::<missing::Event>::builder().attach().map_err(|e| format!(\"{e}\"))?;";
    let other = "    let _ = missing::other(); // a note, заметка";
    write(&ws, "src/lib.rs", &format!("pub fn attach() -> Result<u32, String> {{\n{line}\n{other}\n    Ok(n)\n}}\n"));
    let _ = try_run_indexing(index_opts(&ws, &cas, &driver));
    let index = ridx_format::WorkspaceIndex::open(&ws).expect("the crate is indexed with its errors");
    let lib = ws.join("src/lib.rs").display().to_string();
    // One column inside the name (1-based, in characters).
    let at = |l: u32, text: &str, name: &str| {
        let col = text[..text.find(name).unwrap()].chars().count() as u32 + 2;
        index.find_definition_at(&lib, l, col).map(|d| d.path.to_string())
    };
    for name in ["Event", "builder", "attach()", "map_err", "::<"] {
        let found = at(2, line, name);
        assert!(!found.as_deref().is_some_and(|p| p.contains("ControlFlow") || p.contains("Try::branch")), "`{name}`: {found:?}");
    }
    // Nor is a name without a reference the function it is written in.
    for name in ["other", "note", "заметка"] {
        let found = at(3, other, name);
        assert!(!found.as_deref().is_some_and(|p| p.ends_with("attach")), "`{name}`: {found:?}");
    }
    let ok = index.find_definition_at(&lib, 4, 6).map(|d| d.path.to_string());
    assert!(ok.as_deref().is_some_and(|p| p.ends_with("Ok")), "`Ok(n)` has its own reference: {ok:?}");
}
