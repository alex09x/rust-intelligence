/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The fast path over units with errors and units that keep the index of another run: what it compiles, what it leaves as
//! it is, and what goes to Cargo.

#[cfg(unix)]
use super::tests::reindex_with;
use super::tests::{indexed_workspace, reindex, VARIANT};
#[cfg(unix)]
use crate::indexer::tests::write_script;
use std::fs;
use std::path::Path;

/// prod-code, issue #7: an edit that broke the build fell back to Cargo after the direct compile failed (36 to 40 s on
/// their workspace), and Cargo stopped on the same errors. The driver indexes a workspace crate with errors and
/// rewrites its sidecar; only a compile that left no index goes to Cargo.
#[cfg(unix)]
#[test]
fn test_an_edit_with_errors_is_indexed_without_cargo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let driver = |name: &str, body: &str| {
        let path = root.join(name);
        write_script(&path, &format!("#!/bin/sh\n{body}\nexit 1\n"));
        path
    };
    let indexes_with_errors = driver("errors-driver", "touch \"$RIDX_OUT_DIR/.deps/w-1.json\"");
    let leaves_nothing = driver("failing-driver", "");
    let error = r#"{"$message_type":"diagnostic","message":"this file contains an unclosed delimiter","level":"error","spans":[{"file_name":"src/lib.rs","is_primary":true}],"rendered":""}"#;
    let cannot_read = driver("stopped-driver", &format!("echo '{error}' >&2"));

    indexed_workspace(&root, VARIANT);
    // The crate's shard, which the publication opens.
    let mut shard = ridx_format::IndexWriter::new("w", "0.1.0");
    shard.write_to(&mut fs::File::create(root.join("target/ridx").join(VARIANT).join("w-1.ridx")).unwrap()).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn a() -> u32 { \"x\" }\n").unwrap();
    assert!(!reindex_with(&root, &leaves_nothing), "a compile that indexed nothing goes to Cargo");
    assert!(reindex_with(&root, &cannot_read), "unless it stopped on the text, as Cargo's would");
    // A sidecar time changes past the filesystem's resolution.
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(reindex_with(&root, &indexes_with_errors), "a crate with errors indexed by the driver is published");
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(root.join("target/ridx/ridx_manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["complete"], true, "the edit fixing it is compiled here too");
}

/// A crate with an open bracket is no unit's change once the bracket is taken back, though a crate it depends on changed
/// meanwhile: its index stayed the one made against the crate before.
#[cfg(unix)]
#[test]
fn test_a_text_taken_back_is_indexed_against_what_changed_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let app = root.join("app/src/lib.rs");
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    // The compiler does not get past the bracket. Of any other text it leaves an index, which says the text it is of.
    let driver = root.join("driver");
    let error = r#"{"$message_type":"diagnostic","message":"unclosed delimiter","level":"error","spans":[{"is_primary":true}]}"#;
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in *app/src/lib.rs*) unit=app;; *src/lib.rs*) unit=w;; *) exit 0;; esac\necho $unit >> \"{log}\"\n\
         if [ $unit = app ] && grep -q open '{app}'; then echo '{error}' >&2; exit 1; fi\n\
         touch '{metadata}'/lib$unit.rmeta\ncp '{next}'/$unit.json \"$RIDX_OUT_DIR/.deps/$unit-1.json\"\n",
        log = root.join("log").display(),
        app = app.display(),
        metadata = root.join("target/ridx-direct/deps").display(),
        next = root.join("next").display(),
    );
    write_script(&driver, &script);
    indexed_workspace(&root, VARIANT);
    let deps = root.join("target/ridx").join(VARIANT).join(".deps");
    let says = |unit: &str, file: &Path, args: &[&str]| {
        serde_json::json!({
            "name": unit, "generation": "1", "compiler_args": args, "own_sources": [file],
            "env": { "CARGO_MANIFEST_DIR": root.display().to_string(), "CARGO_PKG_NAME": unit },
            "file_hashes": { file.display().to_string(): ridx_format::fnv1a_64(&fs::read(file).unwrap()) },
        })
        .to_string()
    };
    let lib = root.join("src/lib.rs");
    fs::write(&app, "pub fn b() { w::a() }\n").unwrap();
    let (w_args, app_args) = (["--crate-name", "w", "src/lib.rs"], ["--crate-name", "app", "app/src/lib.rs", "--extern", "w=libw.rmeta"]);
    fs::write(root.join("libw.rmeta"), "").unwrap();
    fs::write(deps.join("w-1.json"), says("w", &lib, &w_args)).unwrap();
    fs::write(deps.join("app-1.json"), says("app", &app, &app_args)).unwrap();
    for unit in ["w", "app"] {
        let mut shard = ridx_format::IndexWriter::new(unit, "0.1.0");
        shard.write_to(&mut fs::File::create(root.join("target/ridx").join(VARIANT).join(format!("{unit}-1.ridx"))).unwrap()).unwrap();
    }
    fs::create_dir_all(root.join("next")).unwrap();
    let saved = |file: &Path, text: &str| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(file, text).unwrap();
        fs::write(root.join("next/w.json"), says("w", &lib, &w_args)).unwrap();
        fs::write(root.join("next/app.json"), says("app", &app, &app_args)).unwrap();
        let _ = fs::remove_file(root.join("log"));
        assert!(reindex_with(&root, &driver), "{text}: Cargo");
        fs::read_to_string(root.join("log")).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
    };
    assert_eq!(saved(&app, "pub fn b() { w::a() }\npub fn open( {\n"), "app");
    assert_eq!(saved(&lib, "pub fn a() {}\npub fn more() {}\n"), "w app");
    assert_eq!(saved(&app, "pub fn b() { w::a() }\n"), "app", "it is compiled against `w` as it is now");
    assert_eq!(saved(&app, "pub fn b() { w::a() }\n"), "", "up to date");
}

/// Review of PR #24: a unit kept from the index of another configuration, behind a crate that did not build after a
/// manifest edit, has that configuration's arguments, without the `--extern` of a dependency added since. Cargo builds it.
#[cfg(unix)]
#[test]
fn test_a_unit_kept_from_another_configuration_is_not_compiled_from_its_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let driver = root.join("errors-driver");
    write_script(&driver, "#!/bin/sh\ntouch \"$RIDX_OUT_DIR/.deps/w-1.json\"\nexit 1\n");
    indexed_workspace(&root, VARIANT);
    let mut shard = ridx_format::IndexWriter::new("w", "0.1.0");
    shard.write_to(&mut fs::File::create(root.join("target/ridx").join(VARIANT).join("w-1.ridx")).unwrap()).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn a() -> u32 { \"x\" }\n").unwrap();
    let sidecar = root.join("target/ridx").join(VARIANT).join(".deps/w-1.json");
    let mut j: serde_json::Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
    j["kept_from"] = "dev-0".into();
    fs::write(&sidecar, serde_json::to_vec(&j).unwrap()).unwrap();
    assert!(!reindex_with(&root, &driver), "Cargo builds it");
    j.as_object_mut().unwrap().remove("kept_from");
    fs::write(&sidecar, serde_json::to_vec(&j).unwrap()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(reindex_with(&root, &driver), "a unit of this configuration is compiled here");
}

/// A binary with `required-features` the configuration leaves off, which has its last index as its check with those
/// features failed here: every save in the library it uses went to Cargo, 20 to 45 s, and Cargo left it out again. It
/// keeps its index; an edit of its own source still goes to Cargo.
#[cfg(unix)]
#[test]
fn test_a_kept_unit_needing_features_left_off_keeps_its_index() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    // Builds whatever it is given: a kept unit reaching it would be compiled from another configuration's arguments.
    let driver = root.join("driver");
    write_script(&driver, "#!/bin/sh\ntouch \"$RIDX_OUT_DIR/.deps/w-1.json\"\nexit 0\n");
    indexed_workspace(&root, VARIANT);
    let variant = root.join("target/ridx").join(VARIANT);
    let s = |v: &str| v.to_string();
    let lib_args = [s("--crate-name"), s("w"), s("src/lib.rs"), s("--cfg"), s("feature=\"default\"")];
    let lib_sidecar = variant.join(".deps/w-1.json");
    let mut j: serde_json::Value = serde_json::from_slice(&fs::read(&lib_sidecar).unwrap()).unwrap();
    j["compiler_args"] = serde_json::json!(lib_args);
    fs::write(&lib_sidecar, serde_json::to_vec(&j).unwrap()).unwrap();
    let ui = root.join("src/bin/ui.rs");
    fs::create_dir_all(ui.parent().unwrap()).unwrap();
    fs::write(&ui, "fn main() {}\n").unwrap();
    let ui_args = [s("--crate-name"), s("ui"), s("src/bin/ui.rs"), s("--cfg"), s("feature=\"default\""), s("--cfg"), s("feature=\"ui\""), s("--extern"), s("w=libw.rmeta")];
    let ui_sidecar = serde_json::json!({
        "name": "ui", "kept_from": "dev-1", "compiler_args": ui_args,
        "env": { "CARGO_MANIFEST_DIR": root.display().to_string(), "CARGO_PKG_NAME": "w" },
        "own_sources": [ui.display().to_string()],
        "file_hashes": { ui.display().to_string(): ridx_format::fnv1a_64(b"fn main() {}\n") },
    });
    fs::write(variant.join(".deps/ui-1.json"), serde_json::to_vec(&ui_sidecar).unwrap()).unwrap();
    for name in ["w", "ui"] {
        let mut shard = ridx_format::IndexWriter::new(name, "0.1.0");
        shard.write_to(&mut fs::File::create(variant.join(format!("{name}-1.ridx"))).unwrap()).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    // An interface edit: the units using the library are compiled after it.
    fs::write(root.join("src/lib.rs"), "pub fn a() {}\npub fn b() {}\n").unwrap();
    assert!(reindex_with(&root, &driver), "reached through the library it uses: it keeps its index, no Cargo");
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&ui, "fn main() { let _y = 2; }\n").unwrap();
    assert!(!reindex_with(&root, &driver), "its own source changed: Cargo");
}

/// A workspace whose packages need a Linux-only crate, opened on macOS: a binary being written in one of them, and a unit
/// kept from another configuration, sent every save to Cargo (30 s), which leaves them out as well. A package the last
/// check recorded as not built here keeps its index on the fast path, and no driver runs for it.
#[test]
fn test_a_package_that_cannot_build_here_sends_no_edit_to_cargo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let record = root.join("target/ridx").join(super::coverage::NOT_BUILT_HERE);
    indexed_workspace(&root, VARIANT);
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::create_dir_all(root.join("src/bin")).unwrap();
    fs::write(root.join("src/bin/new_tool.rs"), "fn main() {}\n").unwrap();
    assert!(!reindex(&root), "a new file no unit reads goes to Cargo");
    fs::write(&record, serde_json::to_vec(&[&root]).unwrap()).unwrap();
    assert!(reindex(&root), "not in a package that cannot build here: up to date");

    let mut shard = ridx_format::IndexWriter::new("w", "0.1.0");
    shard.write_to(&mut fs::File::create(root.join("target/ridx").join(VARIANT).join("w-1.ridx")).unwrap()).unwrap();
    let sidecar = root.join("target/ridx").join(VARIANT).join(".deps/w-1.json");
    let mut j: serde_json::Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
    j["kept_from"] = "dev-0".into();
    fs::write(&sidecar, serde_json::to_vec(&j).unwrap()).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn a() -> u32 { 1 }\n").unwrap();
    assert!(reindex(&root), "a kept unit of such a package keeps its index, without compiling (there is no driver)");
    fs::remove_file(&record).unwrap();
    assert!(!reindex(&root), "of any other package, Cargo builds it");
}

/// Review of PR #24: a fallback to Cargo after the fast path compiled a unit leaves that unit's new hashes in place, and a
/// run stopped before Cargo was done found everything up to date and never came back to the unit that failed.
#[cfg(unix)]
#[test]
fn test_a_fallback_after_a_unit_was_compiled_leaves_the_index_incomplete() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    // `w` builds; `t`, which depends on it, leaves no index.
    let driver = root.join("half-driver");
    write_script(&driver, "#!/bin/sh\ncase \"$*\" in *tests/t.rs*) exit 1;; esac\ntouch \"$RIDX_OUT_DIR/.deps/w-1.json\"\n");
    indexed_workspace(&root, VARIANT);
    let test_file = root.join("tests/t.rs");
    fs::create_dir_all(test_file.parent().unwrap()).unwrap();
    fs::write(&test_file, "fn t() {}\n").unwrap();
    let t = serde_json::json!({
        "name": "t",
        "compiler_args": ["--crate-name", "t", test_file.display().to_string(), "--test", "--extern", "w=/nowhere/libw.rmeta"],
        "env": { "CARGO_MANIFEST_DIR": root.display().to_string(), "CARGO_PKG_NAME": "w" },
        "own_sources": [test_file.display().to_string()],
        "file_hashes": { test_file.display().to_string(): ridx_format::normalized_source_hash(b"fn t() {}\n") },
    });
    fs::write(root.join("target/ridx").join(VARIANT).join(".deps/t-1.json"), serde_json::to_vec(&t).unwrap()).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn a() { let _x = 1; }\n").unwrap();
    assert!(!reindex_with(&root, &driver), "t leaves no index: Cargo");
    assert!(!reindex_with(&root, &driver), "the next run goes to Cargo too");
    let left = crate::indexer::unfinished::Unfinished::of(&root.join("target/ridx").join(VARIANT)).unwrap();
    assert_eq!((left.by_builder, left.units.len()), (true, 2));
}

/// Found by the live probe of the change above: `mod missing;` indexed with errors, its integration test left out,
/// then the line removed again. The test's sidecar lists the lib's file as it imported it, with the hash of the text
/// before the error, and when it was read first the revert was taken for "up to date" over an index of the broken text.
#[test]
fn test_a_revert_after_errors_is_compiled_whichever_sidecar_is_read_first() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    indexed_workspace(&root, VARIANT);
    let lib = root.join("src/lib.rs");
    let (good, broken) = (b"pub fn a() {}\n".as_slice(), b"pub fn a() {}\nmod missing;\n".as_slice());
    let deps = root.join("target/ridx").join(VARIANT).join(".deps");
    let sidecar = |name: &str, own: &Path, hashes: serde_json::Value| {
        let j = serde_json::json!({
            "name": name,
            "compiler_args": ["--crate-name", name, own.display().to_string()],
            "env": { "CARGO_MANIFEST_DIR": root.display().to_string(), "CARGO_PKG_NAME": "w" },
            "own_sources": [own.display().to_string()],
            "file_hashes": hashes,
        });
        fs::write(deps.join(format!("{name}-1.json")), serde_json::to_vec(&j).unwrap()).unwrap();
    };
    let test_file = root.join("tests/t.rs");
    fs::create_dir_all(test_file.parent().unwrap()).unwrap();
    fs::write(&test_file, "fn t() {}\n").unwrap();
    // The lib indexed with errors; its test, left out, still lists the lib's text from before.
    sidecar("w", &lib, serde_json::json!({ lib.display().to_string(): ridx_format::normalized_source_hash(broken) }));
    sidecar(
        "t",
        &test_file,
        serde_json::json!({
            test_file.display().to_string(): ridx_format::normalized_source_hash(b"fn t() {}\n"),
            lib.display().to_string(): ridx_format::normalized_source_hash(good),
        }),
    );
    fs::write(&lib, good).unwrap();
    assert!(!reindex(&root), "the lib's own record is of the broken text: compiled, not up to date");
    // And the imported file is no change of the test's own: with the lib's record current, nothing is compiled.
    sidecar("w", &lib, serde_json::json!({ lib.display().to_string(): ridx_format::normalized_source_hash(good) }));
    sidecar(
        "t",
        &test_file,
        serde_json::json!({
            test_file.display().to_string(): ridx_format::normalized_source_hash(b"fn t() {}\n"),
            lib.display().to_string(): ridx_format::normalized_source_hash(broken),
        }),
    );
    assert!(reindex(&root), "up to date");
}
