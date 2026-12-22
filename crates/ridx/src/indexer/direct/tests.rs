/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::config::compute_workspace_config_hashes;
use super::try_direct_crate_indexing;
use crate::indexer::types::IndexOptions;
use std::fs;
use std::path::Path;
use std::time::Instant;

const VARIANT: &str = "variants/dev-1";

/// An indexed one-crate workspace: its manifest names `active` as the published variant, from a check that built
/// every crate.
fn indexed_workspace(root: &Path, active: &str) {
    partly_indexed_workspace(root, active, true);
}

fn partly_indexed_workspace(root: &Path, active: &str, complete: bool) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"w\"\nversion = \"0.1.0\"\n").unwrap();
    let lib = root.join("src/lib.rs");
    fs::write(&lib, "pub fn a() {}\n").unwrap();
    let deps = root.join("target/ridx").join(VARIANT).join(".deps");
    fs::create_dir_all(&deps).unwrap();
    let sidecar = serde_json::json!({
        "name": "w",
        "compiler_args": ["--crate-name", "w", "src/lib.rs"],
        "env": { "CARGO_MANIFEST_DIR": root.display().to_string(), "CARGO_PKG_NAME": "w" },
        "own_sources": [lib.display().to_string()],
        "file_hashes": { lib.display().to_string(): ridx_format::fnv1a_64(b"pub fn a() {}\n") },
    });
    fs::write(deps.join("w-1.json"), serde_json::to_vec(&sidecar).unwrap()).unwrap();
    let manifest = serde_json::json!({ "variant_dir": active, "config_hashes": compute_workspace_config_hashes(root), "complete": complete });
    fs::write(root.join("target/ridx/ridx_manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
}

/// Runs the fast path with a driver that does not exist: any compilation fails it.
fn reindex(root: &Path) -> bool {
    reindex_with(root, &root.join("no-driver"))
}

fn reindex_with(root: &Path, driver: &Path) -> bool {
    let base = root.join("target/ridx");
    let variant = base.join(VARIANT);
    let opts = IndexOptions::default();
    try_direct_crate_indexing(
        &variant.join(".deps"),
        &variant,
        &base,
        root,
        &root.join("Cargo.toml"),
        driver,
        &root.join("cache"),
        None,
        "dev-1",
        VARIANT,
        "dev",
        &opts,
        Instant::now(),
    )
    .is_some()
}

/// On BTCR a watched-file report of the whole tree (Zed after a rescan) ran a full `cargo check` for an index nothing
/// had changed: about 70 s, with rustc and ridx-driver at 1.5–3 GB.
#[test]
fn test_an_unchanged_workspace_is_not_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    indexed_workspace(&root, VARIANT);
    let manifest = root.join("target/ridx/ridx_manifest.json");
    let before = fs::read(&manifest).unwrap();
    assert!(reindex(&root), "nothing changed: up to date, no compilation");
    assert_eq!(fs::read(&manifest).unwrap(), before, "the published manifest is left as it is");

    fs::write(root.join("src/lib.rs"), "pub fn a() { let _x = 1; }\n").unwrap();
    assert!(!reindex(&root), "an edited source is compiled");

    indexed_workspace(&root, VARIANT);
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"w\"\nversion = \"0.2.0\"\n").unwrap();
    assert!(!reindex(&root), "a changed Cargo.toml goes to Cargo");

    indexed_workspace(&root, "variants/release-1");
    assert!(!reindex(&root), "another variant is published: this one is built and published");

    // Review of 3690a98d: a crate that failed in the last check has no sidecar, so nothing here sees it change.
    partly_indexed_workspace(&root, VARIANT, false);
    assert!(!reindex(&root), "the last check did not build every crate: Cargo runs again");
}

/// A module left out by a `cfg` here (one that builds only on Linux, edited on macOS) is compiled by no unit. Each save
/// of it went to Cargo (10 to 15 s), which left it out again. A file a run found untracked and already there at the
/// published index stays off Cargo when edited; a file new since still goes to Cargo, as it may be a new target.
#[test]
fn test_an_edit_of_a_module_no_unit_compiles_stays_off_cargo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    let off = root.join("src/linux_only.rs");
    fs::write(&off, "pub fn f() {}\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    indexed_workspace(&root, VARIANT);
    let known = root.join("target/ridx").join(VARIANT).join(super::untracked::KNOWN);

    assert!(reindex(&root), "nothing changed: up to date");
    assert_eq!(fs::read_to_string(&known).unwrap(), format!("{}\n", off.display()), "found untracked, there at the index");

    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&off, "pub fn f() { let _x = 1; }\n").unwrap();
    assert!(reindex(&root), "its edit changes no unit: still up to date, no Cargo");
    assert!(reindex(&root), "and again");

    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(root.join("src/new_mod.rs"), "pub fn g() {}\n").unwrap();
    assert!(!reindex(&root), "a file new since the index goes to Cargo");
}

/// Review of PR #31: after a Cargo index the first edit of such a file came with no run before it to list the file, so
/// it went to Cargo, and every edit after it as well. The check lists them itself: those there when it started. A
/// file that appeared while it ran may be a target it did not see, even one moved in with its old time, and a new
/// symlink to a listed file is a new file.
#[cfg(unix)]
#[test]
fn test_a_cargo_index_lists_the_files_no_unit_compiles() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("examples")).unwrap();
    let off = root.join("src/linux_only.rs");
    fs::write(&off, "pub fn f() {}\n").unwrap();
    let scratch = root.join("scratch.rs");
    fs::write(&scratch, "fn main() {}\n").unwrap();
    // Under a hidden directory and a directory symlink, which the fast path walks too (review of PR #31).
    let outside = tempfile::tempdir().unwrap();
    let (hidden, linked) = (root.join("src/.platform/off.rs"), root.join("src/linked/off.rs"));
    fs::create_dir_all(hidden.parent().unwrap()).unwrap();
    fs::write(&hidden, "pub fn h() {}\n").unwrap();
    fs::write(outside.path().join("off.rs"), "pub fn l() {}\n").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("src/linked")).unwrap();
    let nested_target = root.join("src/target/off.rs");
    fs::create_dir_all(nested_target.parent().unwrap()).unwrap();
    fs::write(&nested_target, "pub fn t() {}\n").unwrap();
    let templates = root.join("src/templates/demo.rs");
    fs::create_dir_all(templates.parent().unwrap()).unwrap();
    fs::write(&templates, "fn main() {}\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let before = super::untracked::snapshot(&root);
    let (late, moved) = (root.join("examples/late.rs"), root.join("examples/moved.rs"));
    fs::write(&late, "fn main() {}\n").unwrap();
    fs::rename(&scratch, &moved).unwrap();
    // A new alias of a directory that was there: its files are new places (review of PR #31).
    std::os::unix::fs::symlink(root.join("src/templates"), root.join("benches")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    indexed_workspace(&root, VARIANT);
    let (base, variant) = (root.join("target/ridx"), root.join("target/ridx").join(VARIANT));
    super::untracked::record_after_cargo(&variant, &base, &root, &before);
    let listed = fs::read_to_string(variant.join(super::untracked::KNOWN)).unwrap();
    let mut expected =
        vec![hidden.display().to_string(), linked.display().to_string(), off.display().to_string(), nested_target.display().to_string(), templates.display().to_string()];
    expected.sort();
    assert_eq!(listed.lines().collect::<Vec<_>>(), expected, "listed: there when the check started");

    assert!(!reindex(&root), "made while the check ran: Cargo");
    fs::remove_file(&late).unwrap();
    assert!(!reindex(&root), "moved in while the check ran, its time older than the manifest: Cargo");
    fs::remove_file(&moved).unwrap();
    assert!(!reindex(&root), "a file under a directory alias made while the check ran: Cargo");
    fs::remove_file(root.join("benches")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&off, "pub fn f() { let _x = 1; }\n").unwrap();
    assert!(reindex(&root), "the first run after the Cargo index is its edit: up to date, no Cargo");

    std::thread::sleep(std::time::Duration::from_millis(20));
    std::os::unix::fs::symlink(&off, root.join("examples/demo.rs")).unwrap();
    assert!(!reindex(&root), "a new symlink to a listed file may be a new example: Cargo");
}

/// prod-code, issue #7: an edit that broke the build fell back to Cargo after the direct compile failed (36 to 40 s on
/// their workspace), and Cargo stopped on the same errors. The driver indexes a workspace crate with errors and
/// rewrites its sidecar; only a compile that left no index goes to Cargo.
#[cfg(unix)]
#[test]
fn test_an_edit_with_errors_is_indexed_without_cargo() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let driver = |name: &str, body: &str| {
        let path = root.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\nexit 1\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let indexes_with_errors = driver("errors-driver", "touch \"$RIDX_OUT_DIR/.deps/w-1.json\"");
    let leaves_nothing = driver("failing-driver", "");

    indexed_workspace(&root, VARIANT);
    // The crate's shard, which the publication opens.
    let mut shard = ridx_format::IndexWriter::new("w", "0.1.0");
    shard.write_to(&mut fs::File::create(root.join("target/ridx").join(VARIANT).join("w-1.ridx")).unwrap()).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn a() -> u32 { \"x\" }\n").unwrap();
    assert!(!reindex_with(&root, &leaves_nothing), "a compile that indexed nothing goes to Cargo");
    // A sidecar time changes past the filesystem's resolution.
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(reindex_with(&root, &indexes_with_errors), "a crate with errors indexed by the driver is published");
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(root.join("target/ridx/ridx_manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["complete"], true, "the edit fixing it is compiled here too");
}

/// An edit inside a function of a crate eleven packages use went to Cargo (17 to 21 s): more than 10 packages were
/// reached. The fast path takes it now; their units compile several at once, and those behind an unchanged interface
/// not at all.
#[cfg(unix)]
#[test]
fn test_an_edit_reaching_eleven_packages_takes_the_fast_path() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    // Indexes every unit as with errors: a compile that leaves an index.
    let driver = root.join("errors-driver");
    fs::write(&driver, "#!/bin/sh\ntouch \"$RIDX_OUT_DIR\"/.deps/*.json\nexit 1\n").unwrap();
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();

    let variant = root.join("target/ridx").join(VARIANT);
    let unit = |name: &str, dir: &Path, args: Vec<String>| {
        let lib = dir.join("src/lib.rs");
        fs::create_dir_all(lib.parent().unwrap()).unwrap();
        fs::write(&lib, "pub fn a() {}\n").unwrap();
        fs::write(dir.join("Cargo.toml"), format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n")).unwrap();
        let sidecar = serde_json::json!({
            "name": name,
            "compiler_args": args,
            "env": { "CARGO_MANIFEST_DIR": dir.display().to_string(), "CARGO_PKG_NAME": name },
            "own_sources": [lib.display().to_string()],
            "file_hashes": { lib.display().to_string(): ridx_format::fnv1a_64(b"pub fn a() {}\n") },
        });
        fs::create_dir_all(variant.join(".deps")).unwrap();
        fs::write(variant.join(".deps").join(format!("{name}-1.json")), serde_json::to_vec(&sidecar).unwrap()).unwrap();
        let mut shard = ridx_format::IndexWriter::new(name, "0.1.0");
        shard.write_to(&mut fs::File::create(variant.join(format!("{name}-1.ridx"))).unwrap()).unwrap();
    };
    let s = |v: &str| v.to_string();
    unit("w", &root, vec![s("--crate-name"), s("w"), s("src/lib.rs")]);
    for i in 1..=11 {
        let name = format!("p{i}");
        unit(&name, &root.join(&name), vec![s("--crate-name"), name.clone(), format!("{name}/src/lib.rs"), s("--extern"), s("w=libw.rmeta")]);
    }
    let manifest = serde_json::json!({ "variant_dir": VARIANT, "config_hashes": compute_workspace_config_hashes(&root), "complete": true });
    fs::write(root.join("target/ridx/ridx_manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();

    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(root.join("src/lib.rs"), "pub fn a() { let _x = 1; }\n").unwrap();
    assert!(reindex_with(&root, &driver), "twelve packages reached: compiled here, not sent to Cargo");
}

/// Review of PR #24: a unit kept from the index of another configuration, behind a crate that did not build after a
/// manifest edit, has that configuration's arguments, without the `--extern` of a dependency added since. Cargo builds it.
#[cfg(unix)]
#[test]
fn test_a_unit_kept_from_another_configuration_is_not_compiled_from_its_arguments() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let driver = root.join("errors-driver");
    fs::write(&driver, "#!/bin/sh\ntouch \"$RIDX_OUT_DIR/.deps/w-1.json\"\nexit 1\n").unwrap();
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();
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

/// A binary with `required-features` the configuration leaves off, kept from the index of another configuration (its
/// check with those features fails here): every save in the library it uses went to Cargo, 20 to 45 s, and Cargo left
/// it out again. It keeps its index; an edit of its own source still goes to Cargo.
#[cfg(unix)]
#[test]
fn test_a_kept_unit_needing_features_left_off_keeps_its_index() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    // Builds whatever it is given: a kept unit reaching it would be compiled from another configuration's arguments.
    let driver = root.join("driver");
    fs::write(&driver, "#!/bin/sh\ntouch \"$RIDX_OUT_DIR/.deps/w-1.json\"\nexit 0\n").unwrap();
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();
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
        "name": "ui", "kept_from": "dev-0", "compiler_args": ui_args,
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

/// Review of PR #24: a bare `name.json` an older driver left, without own sources, beside the current sidecar of the
/// unit naming the same object is only an alias of it, and sends no save to Cargo.
#[test]
fn test_an_old_alias_beside_a_current_sidecar_is_no_unit_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    indexed_workspace(&root, VARIANT);
    let deps = root.join("target/ridx").join(VARIANT).join(".deps");
    let mut j: serde_json::Value = serde_json::from_slice(&fs::read(deps.join("w-1.json")).unwrap()).unwrap();
    j["object_path"] = root.join("target/ridx").join(VARIANT).join("w-1.ridx").display().to_string().into();
    fs::write(deps.join("w-1.json"), serde_json::to_vec(&j).unwrap()).unwrap();
    j.as_object_mut().unwrap().remove("own_sources");
    fs::write(deps.join("w.json"), serde_json::to_vec(&j).unwrap()).unwrap();
    assert!(reindex(&root), "up to date");
    fs::remove_file(deps.join("w-1.json")).unwrap();
    assert!(!reindex(&root), "with the old sidecar alone, Cargo");
}

/// Review of PR #24: a fallback to Cargo after the fast path compiled a unit leaves that unit's new hashes in place, and a
/// run stopped before Cargo was done found everything up to date and never came back to the unit that failed.
#[cfg(unix)]
#[test]
fn test_a_fallback_after_a_unit_was_compiled_leaves_the_index_incomplete() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    // `w` builds; `t`, which depends on it, leaves no index.
    let driver = root.join("half-driver");
    fs::write(&driver, "#!/bin/sh\ncase \"$*\" in *tests/t.rs*) exit 1;; esac\ntouch \"$RIDX_OUT_DIR/.deps/w-1.json\"\n").unwrap();
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();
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
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(root.join("target/ridx/ridx_manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["complete"], false, "the next run goes to Cargo too");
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

/// prod-code, issue #7: the first edit after a Cargo index compiled with an incremental cache of the direct path's own,
/// empty. A unit goes on with the cache its last compile recorded, Cargo's after a Cargo index; one outside the
/// workspace's `target` is not written to.
#[cfg(unix)]
#[test]
fn test_a_unit_keeps_the_incremental_cache_it_was_compiled_with() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let driver = root.join("recording-driver");
    // Asked for the sysroot too, from the directory of these sources.
    fs::write(&driver, "#!/bin/sh\n[ \"$1\" != --sysroot-cas-key ] || exit 0\nprintf '%s\\n' \"$@\" > args.txt\ntouch \"$RIDX_OUT_DIR/.deps/w-1.json\"\n").unwrap();
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();
    let outside = tempfile::tempdir().unwrap();
    let cargo_cache = root.join("target/ridx_cargo/dev/debug/incremental");
    let own_cache = root.join("target/ridx-direct/incremental");
    for (recorded, used) in [(cargo_cache.clone(), cargo_cache), (outside.path().to_path_buf(), own_cache)] {
        indexed_workspace(&root, VARIANT);
        let variant = root.join("target/ridx").join(VARIANT);
        // The crate's shard, which the publication opens.
        let mut shard = ridx_format::IndexWriter::new("w", "0.1.0");
        shard.write_to(&mut fs::File::create(variant.join("w-1.ridx")).unwrap()).unwrap();
        let sidecar = variant.join(".deps/w-1.json");
        let mut j: serde_json::Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        j["compiler_args"] = serde_json::json!(["rustc", "src/lib.rs", "--emit=dep-info,metadata", "-C", format!("incremental={}", recorded.display())]);
        fs::write(&sidecar, serde_json::to_vec(&j).unwrap()).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn a() { let _x = 1; }\n").unwrap();
        assert!(reindex_with(&root, &driver));
        let args = fs::read_to_string(root.join("args.txt")).unwrap();
        let expected = format!("incremental={}", used.display());
        assert!(args.lines().any(|a| a == expected), "{expected} among {args}");
    }
}

/// On BTCR an edit of one file compiled 53 sidecars: each of ~20 units under its two or three names, and the bare
/// `name.json`, never rewritten by the driver, kept the hashes of the text before.
#[test]
fn test_a_unit_is_compiled_once_and_all_its_names_follow() {
    use super::units::{group_by_unit, hash_matches, refresh_aliases};
    let dir = tempfile::tempdir().unwrap();
    let entry = |stem: &str| (stem.to_string(), "w".to_string(), Vec::new(), Default::default(), Default::default(), dir.path().join(format!("{stem}.json")));
    let obj = |stem: &str| Some(format!("/v/{stem}.ridx"));
    let sidecars = vec![
        (entry("w"), obj("w-aa")),
        (entry("w_00000000000000ff"), obj("w-aa")),
        (entry("w-aa"), obj("w-aa")),
        (entry("w-bb"), obj("w-bb")),
        (entry("w_00000000000000ee"), obj("w-bb")),
        (entry("old"), None),
    ];
    let (units, aliases) = group_by_unit(sidecars);
    let mut ids: Vec<&str> = units.iter().map(|u| u.0.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["old", "w-aa", "w-bb"], "one entry per object, described by the sidecar named after it");
    let names = |id: &str| aliases[id].iter().map(|p| p.file_stem().unwrap().to_string_lossy().to_string()).collect::<Vec<_>>();
    assert_eq!(names("w-aa"), ["w_00000000000000ff", "w"]);
    assert_eq!(names("w-bb"), ["w_00000000000000ee"]);
    // Review of 3690a98d: without the sidecar named after the object, the bare `name.json` the driver never rewrites
    // is not the one copied over the rest.
    let (units, _) = group_by_unit(vec![(entry("w"), obj("w-cc")), (entry("w_00000000000000dd"), obj("w-cc"))]);
    assert_eq!(units[0].0, "w_00000000000000dd");

    fs::write(dir.path().join("w-aa.json"), "{\"fresh\":1}").unwrap();
    fs::write(dir.path().join("w.json"), "{\"stale\":1}").unwrap();
    refresh_aliases(&dir.path().join("w-aa.json"), &aliases["w-aa"]);
    assert_eq!(fs::read_to_string(dir.path().join("w.json")).unwrap(), "{\"fresh\":1}");
    assert_eq!(fs::read_to_string(dir.path().join("w_00000000000000ff.json")).unwrap(), "{\"fresh\":1}");

    let crlf = b"fn a() {}\r\n";
    let now = super::units::source_hashes(crlf);
    assert!(hash_matches(now, ridx_format::normalized_source_hash(crlf)), "the driver records the normalized hash");
    assert!(hash_matches(now, ridx_format::fnv1a_64(crlf)) && !hash_matches(super::units::source_hashes(b"fn b() {}\n"), ridx_format::fnv1a_64(crlf)));
    // Data that is not UTF-8 (`include_bytes!`) is compared by its bytes: a `\r` put before its `\n` is a change.
    assert!(!hash_matches(super::units::source_hashes(b"\xff\r\n"), ridx_format::fnv1a_64(b"\xff\n")), "review of 49a03585");
}

/// On BTCR `bot-core` includes all of `src/` by `#[path]`, and the sidecars drivers up to 0.3.22 wrote hash only its
/// `lib.rs`: with them every edit of `src/` was "up to date". An own source the sidecar has no hash for is compiled.
#[test]
fn test_an_own_source_without_a_recorded_hash_is_compiled() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    indexed_workspace(&root, VARIANT);
    let (lib, shared) = (root.join("src/lib.rs"), root.join("shared/api.rs"));
    fs::create_dir_all(shared.parent().unwrap()).unwrap();
    fs::write(&shared, "pub fn first() {}\n").unwrap();
    let sidecar = root.join("target/ridx").join(VARIANT).join(".deps/w-1.json");
    let mut j: serde_json::Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
    j["own_sources"] = serde_json::json!([lib.display().to_string(), shared.display().to_string()]);
    fs::write(&sidecar, serde_json::to_vec(&j).unwrap()).unwrap();
    assert!(!reindex(&root), "the module's text is not known: compiled");

    j["file_hashes"][shared.display().to_string()] = serde_json::json!(ridx_format::normalized_source_hash(b"pub fn first() {}\n"));
    fs::write(&sidecar, serde_json::to_vec(&j).unwrap()).unwrap();
    assert!(reindex(&root), "with its hash recorded and unchanged: up to date");

    // An older driver listed no own sources at all: what the crate read is not known, and Cargo indexes it again.
    j.as_object_mut().unwrap().remove("own_sources");
    fs::write(&sidecar, serde_json::to_vec(&j).unwrap()).unwrap();
    assert!(!reindex(&root), "a sidecar of an older driver goes to Cargo");
}
