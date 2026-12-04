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
use crate::indexer::session_report::{CompilerReport, ReportUnit};
use serde_json::json;

fn target(root: &str, label: &str) -> Target {
    Target { root: PathBuf::from(root), label: label.into() }
}

fn diag(line: u64, message: &str) -> Value {
    json!({ "range": { "start": { "line": line, "character": 0 }, "end": { "line": line, "character": 5 } }, "severity": 2, "message": message })
}

fn messages(diags: &[Value]) -> Vec<&str> {
    diags.iter().map(|d| d["message"].as_str().unwrap()).collect()
}

/// Issue #17: `src/b.rs` is a module of two binaries; `other` uses none of it. Its `dead_code` names `other`; what both
/// report does not; a library and its unit tests reporting the same are one target.
#[test]
fn test_a_diagnostic_some_target_compiling_the_file_lacks_names_the_targets_reporting_it() {
    let (app, other) = (target("/w/src/main.rs", "bin `app`"), target("/w/src/other.rs", "bin `other`"));
    let b = PathBuf::from("/w/src/b.rs");
    let mut by = ByTarget::default();
    by.compiled(&app, [PathBuf::from("/w/src/main.rs"), PathBuf::from("/w/src/a.rs"), b.clone()]);
    by.compiled(&other, [PathBuf::from("/w/src/other.rs"), b.clone()]);
    by.add(Some(&other), b.clone(), diag(0, "trait `Shape` is never used"));
    by.add(Some(&app), b.clone(), diag(3, "unused variable: `x`\n\nhelp: prefix it with an underscore: `_x`"));
    by.add(Some(&other), b.clone(), diag(3, "unused variable: `x`\n\nhelp: prefix it with an underscore: `_x`"));
    by.add(Some(&other), b.clone(), diag(0, "trait `Shape` is never used"));
    let files = by.finish();
    assert_eq!(messages(&files[&b]), ["trait `Shape` is never used (in bin `other`)", "unused variable: `x`\n\nhelp: prefix it with an underscore: `_x`"]);
}

#[test]
fn test_the_targets_go_on_the_first_line_in_order() {
    let (a, z) = (target("/w/src/bin/a.rs", "bin `a`"), target("/w/src/bin/z.rs", "bin `z`"));
    let main = target("/w/src/main.rs", "bin `main`");
    let common = PathBuf::from("/w/src/common.rs");
    let mut by = ByTarget::default();
    for t in [&a, &z, &main] {
        by.compiled(t, [common.clone()]);
    }
    by.add(Some(&z), common.clone(), diag(1, "function `f` is never used\n\nnote: `#[warn(dead_code)]` on by default"));
    by.add(Some(&a), common.clone(), diag(1, "function `f` is never used\n\nnote: `#[warn(dead_code)]` on by default"));
    assert_eq!(messages(&by.finish()[&common]), ["function `f` is never used (in bin `a`, bin `z`)\n\nnote: `#[warn(dead_code)]` on by default"]);
}

/// Only a target known to compile the file and not reporting the diagnostic makes it name the targets: one whose
/// sources are not known, or a report from a target not told, says nothing.
#[test]
fn test_without_a_target_known_to_lack_it_nothing_is_named() {
    let (app, other) = (target("/w/src/main.rs", "bin `app`"), target("/w/src/other.rs", "bin `other`"));
    let b = PathBuf::from("/w/src/b.rs");
    let mut alone = ByTarget::default();
    alone.compiled(&other, [b.clone()]);
    alone.add(Some(&other), b.clone(), diag(0, "struct `S` is never constructed"));
    assert_eq!(messages(&alone.finish()[&b]), ["struct `S` is never constructed"], "the only target compiling it");
    let mut unknown = ByTarget::default();
    unknown.add(Some(&other), b.clone(), diag(0, "struct `S` is never constructed"));
    assert_eq!(messages(&unknown.finish()[&b]), ["struct `S` is never constructed"], "no target's sources known");
    let mut untold = ByTarget::default();
    untold.compiled(&app, [b.clone()]);
    untold.compiled(&other, [b.clone()]);
    untold.add(Some(&other), b.clone(), diag(0, "struct `S` is never constructed"));
    untold.add(None, b.clone(), diag(0, "struct `S` is never constructed"));
    assert_eq!(messages(&untold.finish()[&b]), ["struct `S` is never constructed"], "a reporter not told may be `app`");
}

/// Review of d938bb64: a library and a `[[test]]` declared at the library's root file are two targets; what the library
/// alone reports names it.
#[test]
fn test_targets_sharing_a_root_file_are_told_apart_by_kind_and_name() {
    let (lib, test) = (target("/w/src/shared.rs", "lib `shared`"), target("/w/src/shared.rs", "test `shared_test`"));
    let file = PathBuf::from("/w/src/shared.rs");
    let mut by = ByTarget::default();
    by.compiled(&lib, [file.clone()]);
    by.compiled(&test, [file.clone()]);
    by.add(Some(&lib), file.clone(), diag(2, "function `only_outside_tests` is never used"));
    assert_eq!(messages(&by.finish()[&file]), ["function `only_outside_tests` is never used (in lib `shared`)"]);
}

/// A target of Cargo's JSON is named as Cargo heads its warnings.
#[test]
fn test_a_cargo_target_is_named_as_cargo_names_it() {
    let label = |kind: &str, name: &str| Target::of_cargo(&json!({ "kind": [kind], "name": name, "src_path": "/w/x.rs" })).map(|t| t.label);
    assert_eq!(label("bin", "other").as_deref(), Some("bin `other`"));
    assert_eq!(label("example", "demo").as_deref(), Some("example `demo`"));
    assert_eq!(label("rlib", "core-x").as_deref(), Some("lib `core-x`"));
    assert_eq!(label("proc-macro", "derive").as_deref(), Some("lib `derive`"));
    assert_eq!(label("custom-build", "build-script-build").as_deref(), Some("build script"));
    assert!(Target::of_cargo(&json!({ "name": "x" })).is_none(), "no root");
}

/// A check's metadata `deps/libother-<hash>.rmeta` has its sources in `deps/other-<hash>.d`, relative to where Cargo ran
/// rustc; a space in a name is escaped.
#[test]
fn test_the_sources_of_a_target_come_from_its_dep_info() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let deps = root.join("target/debug/deps");
    std::fs::create_dir_all(&deps).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    for f in ["src/other.rs", "src/b.rs", "src/c d.rs"] {
        std::fs::write(root.join(f), "").unwrap();
    }
    let rmeta = deps.join("libother-0123abcd.rmeta");
    let d = format!(
        "{0}/other-0123abcd.d: src/other.rs src/b.rs src/c\\ d.rs\n\n{0}/libother-0123abcd.rmeta: src/other.rs src/b.rs src/c\\ d.rs\n\nsrc/other.rs:\nsrc/b.rs:\nsrc/c\\ d.rs:\n\n# env-dep:CARGO_PKG_NAME=twobin\n",
        deps.display()
    );
    std::fs::write(deps.join("other-0123abcd.d"), d).unwrap();
    let sources = dep_info_sources(&rmeta, &root).unwrap();
    assert_eq!(sources, [root.join("src/other.rs"), root.join("src/b.rs"), root.join("src/c d.rs")]);
    assert!(dep_info_sources(&deps.join("libnone-1.rmeta"), &root).is_none());
}

/// The same in a session: two units compile the edited `b.rs`, the one of `other` reports its `dead_code`.
#[test]
fn test_a_sessions_diagnostic_some_unit_lacks_names_the_units_reporting_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let b = root.join("src/b.rs");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(&b, "pub trait Shape {}\n").unwrap();
    std::fs::write(root.join("src/main.rs"), "mod b;\nfn main() {}\n").unwrap();
    std::fs::write(root.join("src/other.rs"), "mod b;\nfn main() {}\n").unwrap();
    let manifest = "[package]\nname = \"twobin\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[bin]]\nname = \"other\"\npath = \"src/other.rs\"\n\n[[bin]]\nname = \"app\"\npath = \"src/main.rs\"\n";
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    let unit = |file: &str, name: &str| ReportUnit { root: root.join(file), crate_name: name.into(), sources: Some([root.join(file), b.clone()].into()) };
    let dead = json!({
        "$message_type": "diagnostic", "message": "trait `Shape` is never used", "code": { "code": "dead_code" }, "level": "warning", "children": [],
        "spans": [{ "file_name": b.display().to_string(), "is_primary": true, "line_start": 1, "line_end": 1, "column_start": 11, "column_end": 16, "label": null, "text": [] }]
    });
    let report = CompilerReport {
        messages: vec![dead],
        message_units: vec![Some(1)],
        units: vec![unit("src/main.rs", "app"), unit("src/other.rs", "other")],
        checked: [b.clone()].into(),
        ..Default::default()
    };
    let files = crate::lsp::presentation::session_diag::session_files(&root, &report, &[(b.clone(), "pub trait Shape {}\n".into())]);
    assert_eq!(messages(&files[&b].diagnostics), ["trait `Shape` is never used (in bin `other`)"]);
}
