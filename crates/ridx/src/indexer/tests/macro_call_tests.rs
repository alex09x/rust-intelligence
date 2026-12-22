/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue #88: a macro call was a reference only when the code it made named something by a path. `twice!(total)`, made
//! of `$e * 2`, had none.

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use ridx_format::{DefKind, RefEntry, WorkspaceIndex};

const LIB: &str = r#"macro_rules! arg { ($e:expr) => { $e }; }
macro_rules! twice { ($e:expr) => { $e * 2 }; }
macro_rules! literal { () => { 2 }; }
macro_rules! method { ($e:expr) => { $e.abs() }; }
macro_rules! statement { ($e:expr) => { let _q = $e; }; }
macro_rules! branch { ($e:expr) => { if $e > 0 { 1 } else { 2 } }; }
macro_rules! item { ($n:ident) => { pub fn $n() {} }; }
macro_rules! pattern { () => { 1 }; }
macro_rules! kind { () => { i32 }; }
macro_rules! outer { ($e:expr) => { twice!($e) }; }
item!(made);
pub fn f(t: i32) -> kind!() {
    statement!(t);
    let n = match t { pattern!() => literal!(), _ => method!(t) };
    n + arg!(twice!(t)) + branch!(t) + outer!(t)
}
"#;

/// The recorded calls of a macro as (file, line, column), from the index alone. No compiled unit has one twice.
fn calls(index: &WorkspaceIndex, name: &str) -> Vec<(String, u32, u32)> {
    let mut all = Vec::new();
    for r in index.readers() {
        let of_macro = |x: &&RefEntry| DefKind::from(x.kind) == DefKind::Macro && r.get_str(x.target_path_offset()).rsplit("::").next() == Some(name);
        let file = |x: &RefEntry| r.get_file(x.span().file_id()).rsplit(['/', '\\']).next().unwrap().to_string();
        let mut at: Vec<_> = r.references().iter().filter(of_macro).map(|x| (file(x), x.span().start_line(), x.span().start_col())).collect();
        at.sort();
        let recorded = at.len();
        at.dedup();
        assert_eq!(at.len(), recorded, "`{name}` is recorded twice at one place");
        all.extend(at);
    }
    all.sort();
    all.dedup();
    all
}

#[test]
fn test_a_call_whose_expansion_names_nothing_leads_to_its_macro() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_macro_twice");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&ws, "Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&ws, "src/lib.rs", "macro_rules! twice {\n    ($e:expr) => { $e * 2 };\n}\npub fn f(total: i32) -> i32 {\n    twice!(total)\n}\n");
    let out = try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index").variant_out_dir;
    let index = WorkspaceIndex::open(&out).expect("open");
    assert_eq!(calls(&index, "twice"), [("lib.rs".to_string(), 5, 5)]);
    for r in index.readers() {
        for x in r.references().iter().filter(|x| DefKind::from(x.kind) == DefKind::Macro) {
            assert_eq!((r.get_str(x.target_path_offset()), x.target_line(), x.target_col()), ("twice", 1, 14), "the macro's definition");
        }
    }
}

#[test]
fn test_every_written_macro_call_is_a_reference() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_macro_calls");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"macros\", \"app\"]\nresolver = \"2\"\n");
    write(&ws, "macros/Cargo.toml", "[package]\nname = \"macros\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&ws, "macros/src/lib.rs", "#[macro_export]\nmacro_rules! add_one { ($e:expr) => { $e + 1 }; }\n");
    write(&ws, "app/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nmacros = { path = \"../macros\" }\n");
    write(&ws, "app/src/lib.rs", LIB);
    write(&ws, "app/src/main.rs", "use macros::add_one as plus;\nfn main() {\n    let _ = plus!(1) + macros::add_one!(2);\n}\n");
    let out = try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index").variant_out_dir;
    let index = WorkspaceIndex::open(&out).expect("open");

    let calls = |name: &str| calls(&index, name);
    let column = |line: u32, call: &str| LIB.lines().nth(line as usize - 1).unwrap().find(call).unwrap() as u32 + 1;
    let lib = |line: u32, call: &str| ("lib.rs".to_string(), line, column(line, call));
    for (name, line) in [("arg", 15), ("literal", 14), ("method", 14), ("statement", 13), ("branch", 15), ("item", 11), ("pattern", 14), ("kind", 12), ("outer", 15)] {
        assert_eq!(calls(name), [lib(line, &format!("{name}!("))], "{name}");
    }
    // As an argument of another macro. The call `outer!` makes is written in no source line of its own.
    assert_eq!(calls("twice"), [lib(15, "twice!(")]);
    // Through a renamed import and by its path, from another crate.
    assert_eq!(calls("add_one"), [("main.rs".to_string(), 1, 13), ("main.rs".to_string(), 3, 13), ("main.rs".to_string(), 3, 32)]);
}
