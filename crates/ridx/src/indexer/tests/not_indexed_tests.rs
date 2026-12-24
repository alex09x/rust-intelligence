/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The index says which targets it has no data for, and why (issue #156).

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::IndexOptions;
use ridx_format::WorkspaceIndex;
use serde_json::{json, Value};
use std::path::Path;

const UNCLOSED: &str = "pub fn base() -> u8 {\n    1\n";

/// `app` uses `base`, and `user` uses `proto`, which has a build script.
fn workspace(ws: &Path) {
    write(ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"base\", \"proto\", \"user\"]\nresolver = \"2\"\n");
    let package = |name: &str, rest: &str| write(ws, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}"));
    let behind = |name: &str| format!("[[example]]\nname = \"{name}\"\nrequired-features = [\"extra\"]\n");
    package(
        "app",
        &format!("[features]\nextra = []\n[dependencies]\nbase = {{ path = \"../base\" }}\n{}{}[[test]]\nname = \"off\"\ntest = false\n", behind("broken"), behind("shown")),
    );
    write(ws, "app/src/lib.rs", "pub fn app() -> u8 {\n    base::base()\n}\n");
    write(ws, "app/src/main.rs", "fn main() {}\n");
    write(ws, "app/tests/it.rs", "#[test]\nfn it() {}\n");
    write(ws, "app/tests/off.rs", "#[test]\nfn off() {}\n");
    write(ws, "app/examples/broken.rs", "fn main() {\n");
    write(ws, "app/examples/shown.rs", "fn main() {\n    app::app();\n}\n");
    package("base", "");
    write(ws, "base/src/lib.rs", UNCLOSED);
    package("proto", "");
    write(ws, "proto/build.rs", "fn main() {\n    panic!(\"no protoc\");\n}\n");
    write(ws, "proto/src/lib.rs", "pub fn proto() {}\n");
    package("user", "[dependencies]\nproto = { path = \"../proto\" }\n");
    write(ws, "user/src/lib.rs", "pub fn user() {\n    proto::proto()\n}\n");
}

/// Each of `listed`: `package kind target`, a `+` for its unit tests, the reason, and what it is about.
fn told(listed: &Value) -> Vec<String> {
    let text = |of: &Value| of.as_str().unwrap().to_string();
    let told = |of: &Value| {
        let tests = if of["tests"] == true { "+" } else { "" };
        let needs: String = of["needs"].as_array().unwrap().iter().map(|need| format!(" {}", text(need))).collect();
        format!("{} {} {}{tests} {}{needs}", text(&of["package"]), text(&of["kind"]), text(&of["target"]), text(&of["reason"]))
    };
    listed.as_array().unwrap_or_else(|| panic!("no list: {listed}")).iter().map(told).collect()
}

#[test]
fn an_index_names_the_targets_it_does_not_have() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_not_indexed");
    let ws = dir.0.canonicalize().unwrap().join("ws");
    let cas = dir.0.join("cas");
    workspace(&ws);
    // What the manifest says, and the index that a server loads.
    let index = |package: Option<&str>| {
        let run = try_run_indexing(IndexOptions { package: package.map(str::to_string), ..index_opts(&ws, &cas, &driver) }).expect("index");
        assert!(!run.variant_out_dir.join(".failed").exists(), "the notes of a run go with it");
        let manifest: Value = serde_json::from_slice(&fs::read(ws.join("target/ridx/ridx_manifest.json")).unwrap()).unwrap();
        assert_eq!(json!(WorkspaceIndex::open(&ws).unwrap().not_indexed()), manifest["not_indexed"]);
        (told(&manifest["not_indexed"]), manifest["complete"] == true)
    };

    let (missing, complete) = index(None);
    let of_app = ["lib app", "lib app+", "bin app", "bin app+", "example broken", "example shown", "test it", "test off"].map(|target| format!("app {target} dependency base"));
    let others = ["base lib base doesNotCompile", "base lib base+ doesNotCompile", "proto lib proto buildScript proto", "proto lib proto+ buildScript proto"];
    let of_user = ["user lib user buildScript proto", "user lib user+ buildScript proto"];
    assert_eq!(missing, of_app.into_iter().chain(others.into_iter().chain(of_user).map(str::to_string)).collect::<Vec<_>>());
    assert!(!complete);

    write(&ws, "base/src/lib.rs", &format!("{UNCLOSED}}}\n"));
    write(&ws, "proto/build.rs", "fn main() {}\n");
    let left = ["app example broken doesNotCompile", "app test off leftOut"].map(str::to_string);
    assert_eq!(index(None), (left.to_vec(), true));
    // Without the builder there is no other list.
    write(&ws, "user/src/lib.rs", "pub fn user() {\n    proto::proto();\n}\npub fn more() {}\n");
    assert_eq!(index(None), (left.to_vec(), true));
    assert!(ws.join("target/ridx-direct/deps").is_dir(), "compiled on the fast path");

    write(&ws, "app/examples/broken.rs", "fn main() {}\n");
    assert_eq!(index(None), (left[1..].to_vec(), true));

    let (of_user, _) = index(Some("user"));
    assert!(
        of_user.contains(&"proto lib proto+ otherPackage".to_string()) && of_user.iter().all(|target| target.ends_with(" otherPackage") && !target.starts_with("user")),
        "{of_user:?}"
    );
    assert!(!of_user.iter().any(|target| target.starts_with("proto lib proto ")), "a library that it uses: {of_user:?}");
}
