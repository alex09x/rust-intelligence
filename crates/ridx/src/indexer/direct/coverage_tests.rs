/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{expected_units, missing_units, names_its_workspace_dependencies, Indexed, Selection};
use serde_json::{json, Value};
use std::path::PathBuf;

fn target(name: &str, kind: &str, src: &str, test: bool) -> Value {
    json!({ "name": name, "kind": [kind], "src_path": src, "test": test })
}

fn package(targets: Vec<Value>) -> Value {
    json!({ "packages": [{ "name": "core", "targets": targets }] })
}

#[test]
fn test_each_target_is_expected_as_a_check_of_all_targets_compiles_it() {
    let metadata = package(vec![
        target("core", "lib", "/ws/core/src/lib.rs", true),
        target("tool", "bin", "/ws/core/src/main.rs", true),
        target("demo", "example", "/ws/core/examples/demo.rs", false),
        target("it", "test", "/ws/core/tests/it.rs", true),
        target("speed", "bench", "/ws/core/benches/speed.rs", false),
        target("build-script-build", "custom-build", "/ws/core/build.rs", false),
        json!({ "name": "extra", "kind": ["bin"], "src_path": "/ws/core/src/bin/extra.rs", "test": true, "required-features": ["x"] }),
    ]);
    let units: Vec<(String, Option<bool>)> = expected_units(&metadata, Selection::default()).into_iter().map(|u| (u.target, u.test)).collect();
    let expected = [("core", Some(false)), ("core", Some(true)), ("tool", Some(false)), ("tool", Some(true)), ("demo", Some(false)), ("it", None), ("speed", None)];
    assert_eq!(units, expected.map(|(t, test)| (t.to_string(), test)), "no build script, no target behind required features");
}

/// Review of PR #24: a target behind required features the check turns on is one Cargo builds.
#[test]
fn test_a_target_behind_features_the_check_turns_on_is_expected() {
    let mut metadata = package(vec![json!({ "name": "extra", "kind": ["bin"], "src_path": "/ws/core/src/bin/extra.rs", "test": false, "required-features": ["x"] })]);
    metadata["packages"][0]["features"] = json!({ "default": ["std"], "std": ["x"], "x": [], "y": [] });
    let count = |s: Selection| expected_units(&metadata, s).len();
    assert_eq!(count(Selection::default()), 1, "`default` turns on `std`, which turns on `x`");
    assert_eq!(count(Selection { no_default: true, ..Selection::default() }), 0);
    assert_eq!(count(Selection { no_default: true, features: Some("y,core/x"), all: false }), 1, "asked for by the package's name");
    assert_eq!(count(Selection { no_default: true, all: true, features: None }), 1);
}

/// Review of PR #24: a unit kept from another configuration has an `--extern` for each workspace crate its package
/// depends on now, or an edit of that crate would not reach it.
#[test]
fn test_a_kept_unit_names_the_workspace_crates_its_package_depends_on() {
    let lib = |name: &str, lib: &str| json!({ "name": name, "targets": [{ "name": lib, "kind": ["lib"], "src_path": "/ws/x.rs" }], "dependencies": [] });
    let mut app = lib("app", "app");
    app["dependencies"] = json!([{ "name": "util", "kind": null }, { "name": "helper-kit", "kind": "dev" }, { "name": "serde", "kind": null }]);
    let metadata = json!({ "packages": [app, lib("util", "util"), lib("helper-kit", "helper")] });
    let args = |externs: &[&str]| externs.iter().flat_map(|e| ["--extern".to_string(), format!("{e}=/t/lib{e}.rmeta")]).collect::<Vec<_>>();
    let side = json!({ "target_kind": "lib" });
    assert!(names_its_workspace_dependencies(&metadata, "app", &side, &args(&["util"])), "a registry crate is not checked");
    assert!(!names_its_workspace_dependencies(&metadata, "app", &side, &args(&[])), "util added since");
    let mut test = args(&["util"]);
    test.push("--test".into());
    assert!(!names_its_workspace_dependencies(&metadata, "app", &side, &test), "a test needs the dev dependency too");
    test.extend(args(&["helper"]));
    assert!(names_its_workspace_dependencies(&metadata, "app", &side, &test), "named by its library's name");
}

#[test]
fn test_a_unit_without_a_sidecar_is_missing() {
    let metadata = package(vec![target("core", "lib", "/ws/core/src/lib.rs", true), target("speed", "bench", "/ws/core/benches/speed.rs", false)]);
    let expected = expected_units(&metadata, Selection::default());
    let key = |package: &str, target: &str, root: &str| (package.to_string(), target.to_string(), PathBuf::from(root));
    let missing = |indexed: &Indexed| missing_units(&expected, indexed).into_iter().map(|u| (u.target.clone(), u.test)).collect::<Vec<_>>();
    // A bench under `harness = false` is compiled without `--test`.
    let bench = (key("core", "speed", "/ws/core/benches/speed.rs"), (1, 0));
    let mut indexed: Indexed = [(key("core", "core", "/ws/core/src/lib.rs"), (1, 0)), bench.clone()].into();
    assert_eq!(missing(&indexed), vec![("core".to_string(), Some(true))], "the library's test unit");
    indexed.insert(key("core", "core", "/ws/core/src/lib.rs"), (1, 1));
    assert!(missing(&indexed).is_empty());
    indexed.insert(key("core", "core", "/ws/core/src/lib.rs"), (2, 0));
    assert_eq!(missing(&indexed).len(), 1, "a second unit without `--test` may be the library built as a build dependency");
    // Another package that compiles the same files stands for none of them (review of PR #24).
    let other: Indexed = [(key("other", "core", "/ws/core/src/lib.rs"), (1, 1)), (key("other", "speed", "/ws/core/benches/speed.rs"), (1, 0))].into();
    assert_eq!(missing(&other).len(), 3);
}
