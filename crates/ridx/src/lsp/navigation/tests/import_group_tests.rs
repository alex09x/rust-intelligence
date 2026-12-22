/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Module names in imports, in an index the driver made: where each leads and what uses it has.

use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::tests::failed_build_tests::{index_opts, write};
use crate::indexer::tests::{lock_indexer_test, new_test_dir};
use crate::lsp::navigation::{handle_declaration, handle_definition, handle_references};
use crate::lsp::protocol::{path_to_uri, PositionConverter};
use crate::overlay::OverlayManager;
use ridx_format::WorkspaceIndex;
use serde_json::{json, Value};

const LIB: &str = "pub mod a;
mod kinds;
use a::{Alpha, Beta};
use crate::a::{inner::Deep, Gamma};
use self::a::inner::{Deep as Again};
use kinds::Kind;
use Kind::{Left, Right};
use {a::Alpha as First, std::fmt::{self, Debug}};
pub fn all(_: Alpha, _: Beta, _: Gamma, _: Deep, _: Again, _: First, _: &dyn Debug) -> Result<[Kind; 2], fmt::Error> { Ok([Left, Right]) }
";

/// A library and a binary of one name, and a crate that uses the library: `crate` is the root of the crate it is written in.
#[test]
fn test_the_root_of_a_crate_whose_name_another_target_has() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_nav_crate_roots");
    let (root, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"both\", \"user\"]\nresolver = \"2\"\n");
    write(&root, "both/Cargo.toml", "[package]\nname = \"both\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&root, "both/src/lib.rs", "pub struct A;\npub mod m { pub use crate::A as B; }\n");
    write(&root, "both/src/main.rs", "struct C;\nmod n { pub use crate::C as D; }\nfn main() { let _: (n::D, self::C, both::A) = (C, C, both::A); }\n");
    write(&root, "user/Cargo.toml", "[package]\nname = \"user\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nboth = { path = \"../both\" }\n");
    write(&root, "user/src/lib.rs", "pub struct E(pub both::A);\npub mod o { pub use crate::E as F; }\n");
    let ws = WorkspaceIndex::open(&try_run_indexing(index_opts(&root, &cas, &driver)).expect("index").variant_out_dir).expect("open");
    let root = ridx_format::canonicalize_best_effort(&root);
    let (overlays, mut conv) = (OverlayManager::new(), PositionConverter::new());
    let place = |v: &Value| {
        let uri = v["uri"].as_str().unwrap_or_default();
        let from = uri.find("/both/src/").or_else(|| uri.find("/user/src/")).map_or(0, |i| i + 1);
        (uri[from..].to_string(), v["range"]["start"]["line"].as_u64().unwrap_or(99) + 1, v["range"]["start"]["character"].as_u64().unwrap_or(99) + 1)
    };
    let mut ask = |file: &str, line: u64, col: u64| {
        let uri = path_to_uri(&root.join(file).to_string_lossy());
        let msg = json!({ "params": { "textDocument": { "uri": uri }, "position": { "line": line - 1, "character": col - 1 }, "context": { "includeDeclaration": false } } });
        let mut uses: Vec<_> = handle_references(&msg, Some(&ws), &overlays, &mut conv).as_array().unwrap().iter().map(place).collect();
        uses.sort();
        (place(&handle_definition(&msg, Some(&ws), &overlays, &mut conv)), uses)
    };
    let at = |file: &str, line: u64, col: u64| (file.to_string(), line, col);
    let library = (at("both/src/lib.rs", 1, 1), vec![at("both/src/lib.rs", 2, 21), at("both/src/main.rs", 3, 36), at("both/src/main.rs", 3, 54), at("user/src/lib.rs", 1, 18)]);
    assert_eq!(ask("both/src/lib.rs", 2, 21), library, "`crate` in the library");
    assert_eq!(ask("user/src/lib.rs", 1, 18), library, "its name in another crate");
    let binary = (at("both/src/main.rs", 1, 1), vec![at("both/src/main.rs", 2, 17), at("both/src/main.rs", 3, 27)]);
    assert_eq!(ask("both/src/main.rs", 2, 17), binary, "`crate` in the binary");
    assert_eq!(ask("both/src/main.rs", 3, 27), binary, "`self` in the binary");
    // The name comes from the manifest: no edit of the sources renames a crate.
    let uri = path_to_uri(&root.join("user/src/lib.rs").to_string_lossy());
    let msg = json!({ "params": { "textDocument": { "uri": uri }, "position": { "line": 0, "character": 17 }, "newName": "other" } });
    let renamed = crate::lsp::editing::rename::handle_rename(&msg, Some(&ws), &overlays, &mut conv);
    assert!(renamed.is_err(), "{renamed:?}");
}

#[test]
fn test_a_module_before_the_braces_of_an_import() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_nav_import_groups");
    let (root, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&root, "Cargo.toml", "[package]\nname = \"groups\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&root, "src/lib.rs", LIB);
    write(&root, "src/a/mod.rs", "pub mod inner;\npub struct Alpha;\npub struct Beta;\npub struct Gamma;\n");
    write(&root, "src/a/inner.rs", "pub struct Deep;\n");
    write(&root, "src/kinds.rs", "pub enum Kind { Left, Right }\n");
    let out = try_run_indexing(index_opts(&root, &cas, &driver)).expect("index").variant_out_dir;
    let ws = WorkspaceIndex::open(&out).expect("open");

    let root = ridx_format::canonicalize_best_effort(&root);
    let lib = path_to_uri(&root.join("src/lib.rs").to_string_lossy());
    let place = |v: &Value| {
        let start = &v["range"]["start"];
        let file = v["uri"].as_str().unwrap_or_default().rsplit("/src/").next().unwrap_or_default().to_string();
        (file, start["line"].as_u64().unwrap_or(99) + 1, start["character"].as_u64().unwrap_or(99) + 1)
    };
    let (overlays, mut conv) = (OverlayManager::new(), PositionConverter::new());
    // The name `text` written for the `nth` time on a line: its declaration, its definition, and the uses found from it.
    let mut ask = |line: usize, text: &str, nth: usize| {
        let col = LIB.lines().nth(line - 1).unwrap().match_indices(text).nth(nth).unwrap_or_else(|| panic!("no {text} on line {line}")).0;
        let msg = json!({ "params": { "textDocument": { "uri": lib }, "position": { "line": line - 1, "character": col }, "context": { "includeDeclaration": false } } });
        let mut uses: Vec<_> = handle_references(&msg, Some(&ws), &overlays, &mut conv).as_array().unwrap().iter().map(place).collect();
        uses.sort();
        (place(&handle_declaration(&msg, Some(&ws), &overlays, &mut conv)), place(&handle_definition(&msg, Some(&ws), &overlays, &mut conv)), uses)
    };
    let at = |file: &str, line: u64, col: u64| (file.to_string(), line, col);

    let a = (at("lib.rs", 1, 9), at("a/mod.rs", 1, 1), vec![at("lib.rs", 3, 5), at("lib.rs", 4, 12), at("lib.rs", 5, 11), at("lib.rs", 8, 6)]);
    assert_eq!(ask(3, "a", 0), a, "one segment before the braces");
    assert_eq!(ask(4, "a::", 0), a, "after `crate::`");
    assert_eq!(ask(8, "a::", 0), a, "inside a group without a path");
    let inner = (at("a/mod.rs", 1, 9), at("a/inner.rs", 1, 1), vec![at("lib.rs", 4, 16), at("lib.rs", 5, 14)]);
    assert_eq!(ask(5, "inner", 0), inner, "the last of several segments");
    // An enum before the braces.
    let (_, kind, uses) = ask(7, "Kind", 0);
    assert_eq!(kind, at("kinds.rs", 1, 10));
    assert!(uses.contains(&at("lib.rs", 7, 5)), "{uses:?}");
    // `self::` is this module, though the file imports another under `self`; a crate's root has no `mod` line.
    let (declaration, definition, uses) = ask(5, "self", 0);
    assert_eq!((declaration, definition), (at("lib.rs", 1, 1), at("lib.rs", 1, 1)));
    assert_eq!(uses, [at("lib.rs", 4, 5), at("lib.rs", 5, 5)]);
}
