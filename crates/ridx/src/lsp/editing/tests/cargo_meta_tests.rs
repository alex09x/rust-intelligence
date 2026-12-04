/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

fn package(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "").unwrap();
}

/// Review of 8c5b025d: a TOML literal string is read as a basic one; a pattern's every wildcard level is listed.
#[test]
fn test_member_patterns_in_either_quote_are_listed_to_their_depth() {
    assert_eq!(quoted("members = ['a/*', \"b\\\"c\"]"), vec!["a/*".to_string(), "b\"c".to_string()]);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = ['groups/*/members/*']\nresolver = \"2\"\n").unwrap();
    package(&root.join("groups/g1/members/old"), "old");
    let before = fingerprint(&root.join("Cargo.toml"));
    package(&root.join("groups/g1/members/new"), "new");
    assert_ne!(fingerprint(&root.join("Cargo.toml")), before, "a member under a branch already there");
}

/// Review of 8c5b025d: the layout is Cargo's answer now, never a cached one a new member is missing from.
#[test]
fn test_the_layout_sees_a_member_added_since_the_last_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = ['groups/*/members/*']\nresolver = \"2\"\n").unwrap();
    package(&root.join("groups/g1/members/old"), "old");
    let file = root.join("groups/g1/members/old/src/lib.rs");
    let first = layout(&file).unwrap().unwrap();
    assert_eq!(first.packages.len(), 1);
    package(&root.join("groups/g1/members/new"), "new");
    let second = layout(&file).unwrap().unwrap();
    assert_eq!(second.packages.len(), 2, "{:?}", second.packages);
}

/// Issue #17 (review of d938bb64): a target is named as the manifest declares it, not by where its root lies or by
/// `CARGO_BIN_NAME`, which a binary example has too.
#[test]
fn test_a_target_is_known_by_its_root_and_crate_name() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let manifest = "[package]\nname = \"two-bin\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[bin]]\nname = \"other\"\npath = \"src/other.rs\"\n\n[[test]]\nname = \"api\"\npath = \"support/check.rs\"\n\n[[test]]\nname = \"shared\"\npath = \"src/lib.rs\"\n";
    for f in ["src/lib.rs", "src/other.rs", "support/check.rs", "examples/demo.rs"] {
        std::fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
        std::fs::write(root.join(f), "fn main() {}\n").unwrap();
    }
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    let target = |file: &str, krate: &str| target_of(&root.join(file), krate).map(|(k, n)| format!("{k} {n}"));
    assert_eq!(target("src/other.rs", "other").as_deref(), Some("bin other"));
    assert_eq!(target("examples/demo.rs", "demo").as_deref(), Some("example demo"), "a binary example");
    assert_eq!(target("support/check.rs", "api").as_deref(), Some("test api"), "an explicit test at its own path");
    assert_eq!(target("src/lib.rs", "two_bin").as_deref(), Some("lib two_bin"), "the library and its unit tests, named as Cargo names it");
    assert_eq!(target("src/lib.rs", "shared").as_deref(), Some("test shared"), "a test sharing the library's root");
    assert_eq!(target("src/lib.rs", "nothing"), None);
    assert_eq!(target("src/a.rs", "a"), None, "not a target's root");
}
