/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{expected_units, missing_units};
use serde_json::{json, Value};
use std::collections::HashSet;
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
    let units: Vec<(String, Option<bool>)> = expected_units(&metadata).into_iter().map(|u| (u.target, u.test)).collect();
    let expected = [("core", Some(false)), ("core", Some(true)), ("tool", Some(false)), ("tool", Some(true)), ("demo", Some(false)), ("it", None), ("speed", None)];
    assert_eq!(units, expected.map(|(t, test)| (t.to_string(), test)), "no build script, no target behind required features");
}

#[test]
fn test_a_unit_without_a_sidecar_is_missing() {
    let metadata = package(vec![target("core", "lib", "/ws/core/src/lib.rs", true), target("speed", "bench", "/ws/core/benches/speed.rs", false)]);
    let expected = expected_units(&metadata);
    let lib = PathBuf::from("/ws/core/src/lib.rs");
    // A bench under `harness = false` is compiled without `--test`.
    let mut indexed: HashSet<(PathBuf, bool)> = [(lib.clone(), false), (PathBuf::from("/ws/core/benches/speed.rs"), false)].into();
    let missing: Vec<(&str, Option<bool>)> = missing_units(&expected, &indexed).into_iter().map(|u| (u.target.as_str(), u.test)).collect();
    assert_eq!(missing, vec![("core", Some(true))], "the library's test unit");
    indexed.insert((lib, true));
    assert!(missing_units(&expected, &indexed).is_empty());
}
