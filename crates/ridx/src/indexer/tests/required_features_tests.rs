/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Targets behind features the check leaves off, which a check of their own compiles after it.

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use ridx_format::WorkspaceIndex;

/// Cargo has compiled `dep` when it checks `ui`, and does not again: its uses in `ui` named no crate of the index, and
/// the SCIP file had them under another symbol than the uses elsewhere.
#[test]
fn test_a_target_behind_a_feature_names_the_crates_it_uses() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_required_features");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(
        &ws,
        "Cargo.toml",
        "[workspace]\nmembers = [\"dep\"]\n[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[features]\nui = []\n[dependencies]\ndep = { path = \"dep\" }\n[[bin]]\nname = \"ui\"\nrequired-features = [\"ui\"]\n",
    );
    write(&ws, "src/lib.rs", "pub fn app() -> u32 {\n    dep::x()\n}\n");
    write(&ws, "src/bin/ui.rs", "fn main() {\n    println!(\"{}\", app::app() + dep::x());\n}\n");
    write(&ws, "dep/Cargo.toml", "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&ws, "dep/src/lib.rs", "pub fn x() -> u32 {\n    1\n}\n");

    let variant = try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index").variant_out_dir;
    let index = WorkspaceIndex::open(&variant).unwrap();
    let ui = index.readers().iter().find(|reader| reader.crate_name() == "ui").expect("the shard of `ui`");
    let of = |krate: &str| {
        let uses = ui.references().iter().filter(|r| ui.get_str(r.target_path_offset()).split("::").next() == Some(krate));
        uses.map(|r| index.unit_match().readers_for_unit(ui.target_unit(r)).map(|found| index.readers()[found[0]].crate_version())).collect::<Vec<_>>()
    };
    let uses = of("dep");
    assert!(!uses.is_empty() && uses.iter().all(|version| *version == Some("0.1.0")), "{uses:?}");
}
