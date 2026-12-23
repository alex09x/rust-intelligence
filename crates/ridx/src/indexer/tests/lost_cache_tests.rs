/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The cache the indexes of all workspaces share may be deleted while they stay. Every later run called the index up to
//! date, and it answered nothing in the dependencies and in the standard library.

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::shared_cache::{make_library, restore_library};
use crate::indexer::unused::USED;
use crate::indexer::IndexBuilder;
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// A package that uses one of the registry, as the driver sees it: unpacked where Cargo keeps such a one.
fn package(root: &Path) -> PathBuf {
    let unpacked = ".cargo/registry/src/index.example-0/dep-1.0.0";
    write(root, &format!("{unpacked}/Cargo.toml"), "[package]\nname = \"dep\"\nversion = \"1.0.0\"\nedition = \"2021\"\n");
    write(root, &format!("{unpacked}/src/lib.rs"), "pub fn dep() -> u32 {\n    1\n}\n");
    let ws = root.join("app");
    write(
        &ws,
        "Cargo.toml",
        &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ndep = {{ path = \"../{unpacked}\" }}\n\n[workspace]\n"),
    );
    write(&ws, "src/lib.rs", "pub fn app() -> Option<u32> {\n    Some(dep::dep())\n}\n");
    ws
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let paths = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    let mut files: Vec<_> = paths.flat_map(|p| if p.is_dir() { files(&p) } else { vec![p] }).collect();
    files.sort();
    files
}

fn a_deleted_cache_is_made_again(builder: IndexBuilder) {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary().filter(|_| is_installed(builder)) else { return };
    let dir = new_test_dir("ridx_lost_cache");
    let root = dir.0.canonicalize().unwrap();
    let (ws, cas) = (package(&root), root.join("cas"));
    let _cas = EnvGuard::set("RIDX_CACHE_DIR", &cas);
    let run = || {
        let mut options = index_opts(&ws, &cas, &driver);
        options.builder = Some(builder);
        try_run_indexing(options).expect("index").variant_out_dir
    };
    let published = || fs::read(ws.join("target/ridx/ridx_manifest.json")).unwrap();
    let generation = || serde_json::from_slice::<Value>(&published()).unwrap()["generation"].as_u64().unwrap();
    // What the uses of `dep` and `Some` in the package lead to.
    let defined = |variant: &Path| {
        let index = ridx_format::WorkspaceIndex::open(variant).expect("open");
        let at =
            |column| index.find_definition_at(ws.join("src/lib.rs").to_str().unwrap(), 2, column).map(|found| format!("{} in {}:{}", found.name, found.file, found.start_line));
        [at(15), at(5)]
    };
    let variant = run();
    let whole = defined(&variant);
    let in_cache = || files(&cas).into_iter().filter(|f| f.extension().is_some_and(|e| e == "ridx")).map(|f| (fs::read(&f).unwrap(), f)).collect::<Vec<_>>();
    let made = in_cache();
    assert!(whole[0].as_ref().is_some_and(|dep| dep.contains("lib.rs")) && whole[1].as_ref().is_some_and(|some| some.contains("option.rs")), "{whole:?}");
    assert_eq!(made.len(), 4, "the dependency and three libraries: {:?}", files(&cas));

    let hours_ago = |hours: u64| SystemTime::now() - Duration::from_secs(hours * 60 * 60);
    let set = |file: &Path, hours: u64| {
        let times = fs::FileTimes::new().set_accessed(hours_ago(hours)).set_modified(hours_ago(hours));
        fs::OpenOptions::new().write(true).open(file).unwrap().set_times(times).unwrap();
    };
    // One file of the library alone, too.
    let std = made.iter().find_map(|(_, file)| file.ends_with("std.ridx").then(|| file.strip_prefix(&cas).unwrap().to_str().unwrap())).unwrap();
    for lost in ["objects", "sysroot", "", std] {
        let before = generation();
        let path = cas.join(lost);
        if path.is_file() { fs::remove_file(&path) } else { fs::remove_dir_all(&path) }.unwrap();
        // What another driver writes now, and what one left that was stopped.
        let unfinished = ["core.ridx.tmp.1", "core.ridx.tmp.2"].map(|name| path.with_file_name(name));
        if lost == std {
            unfinished.iter().for_each(|file| fs::write(file, "").unwrap());
            set(&unfinished[1], 2);
        }
        if lost.starts_with("sysroot") {
            // A driver that cannot make it leaves the index as it is, and the next run tries again.
            let left = published();
            restore_library(&ws.join("target/ridx"), Path::new("no-such-driver"), &cas);
            assert!(published() == left);
        } else {
            assert_ne!(defined(&variant), whole, "{lost}");
        }
        assert_eq!(defined(&run()), whole, "{lost}");
        assert!(in_cache() == made, "{lost}: {:?}", files(&cas));
        assert_eq!(unfinished.map(|file| file.is_file()), [lost == std, false], "{lost}");
        assert!(generation() > before, "a server loads it: {lost}");
        // And that settles it: nothing is published the next time.
        let after = published();
        run();
        assert!(published() == after, "{lost}");
    }

    // The files count as read when a run uses the index, though the system noted no read for long: when that was last
    // noted a day ago, or before the index was published.
    for (noted, published) in [(25, 30), (3, 2)] {
        made.iter().for_each(|(_, file)| set(file, 40 * 24));
        set(&variant.join(USED), noted);
        set(&ws.join("target/ridx/ridx_manifest.json"), published);
        run();
        for (_, file) in &made {
            assert!(fs::metadata(file).unwrap().accessed().unwrap() > hours_ago(1), "noted {noted} hours ago, published {published}: {file:?}");
        }
    }
}

#[test]
fn test_a_deleted_cache_is_made_again_with_cargo() {
    a_deleted_cache_is_made_again(IndexBuilder::Cargo);
}

#[test]
fn test_a_deleted_cache_is_made_again_with_mitts() {
    a_deleted_cache_is_made_again(IndexBuilder::Mitts);
}

/// The index of the standard library serves every workspace. It was made in the compile of whichever crate came first, and
/// named types as that crate saw them: `test::ExitCode` after a test, `futures::...` in one that uses `futures`.
#[test]
fn test_the_index_of_the_library_is_the_same_from_every_workspace() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_library_index");
    let root = dir.0.canonicalize().unwrap();
    let made_by = |name: &str, edition: &str, file: &str| {
        let (ws, cas) = (root.join(name), root.join(format!("{name}-cas")));
        let _cas = EnvGuard::set("RIDX_CACHE_DIR", &cas);
        write(&ws, "Cargo.toml", &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n\n[workspace]\n"));
        write(&ws, file, "#[test]\nfn one() {}\n");
        try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index");
        files(&cas.join("sysroot")).iter().map(|f| (f.file_name().unwrap().to_os_string(), fs::read(f).unwrap())).collect::<Vec<_>>()
    };
    let from_a_test = made_by("old", "2015", "tests/one.rs");
    assert_eq!(from_a_test.len(), 4, "three libraries, and the list of them");
    assert!(from_a_test == made_by("new", "2021", "src/lib.rs"));
}

/// The index of the library cannot be written: the driver fails then, and a run asks for no more than the driver.
#[test]
fn test_the_driver_fails_when_it_cannot_write_the_index_of_the_library() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_library_unwritable");
    let file = dir.0.join("a-file");
    fs::write(&file, "").unwrap();
    assert!(!make_library("00000000000000aa", &driver, None, &file));
    let mut cmd = std::process::Command::new(&driver);
    cmd.arg("--index-sysroot").env("RIDX_CACHE_DIR", &file).env("RUSTC_BOOTSTRAP", "1");
    let path = crate::indexer::cargo::compute_sysroot_ld_path().unwrap_or_default();
    let out = cmd.envs(crate::indexer::cargo::library_path_vars().iter().map(|var| (var, &path))).output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success() && said.contains("cannot write the index of the library"), "{said}");
}

/// A record whose file no build makes would send every later run to the builder.
#[test]
fn test_the_record_of_a_file_no_build_makes_goes() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_lost_for_good");
    let root = dir.0.canonicalize().unwrap();
    let (ws, cas) = (package(&root), root.join("cas"));
    let _cas = EnvGuard::set("RIDX_CACHE_DIR", &cas);
    let run = || try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index").variant_out_dir;
    let variant = run();
    let of_dep = files(&variant.join(".deps")).into_iter().find(|f| f.file_name().is_some_and(|n| n.to_string_lossy().starts_with("dep"))).unwrap();
    let mut record: Value = serde_json::from_slice(&fs::read(&of_dep).unwrap()).unwrap();
    record["unit_key"] = "00000000000000ff".into();
    record["object_path"] = cas.join("objects/00/00000000000000ff.ridx").to_str().unwrap().into();
    let of_none = of_dep.with_file_name("dep-ff.json");
    fs::write(&of_none, serde_json::to_vec(&record).unwrap()).unwrap();

    run();
    assert!(!of_none.exists() && of_dep.is_file());
    let manifest = || fs::read(ws.join("target/ridx/ridx_manifest.json")).unwrap();
    let after = manifest();
    run();
    assert!(manifest() == after, "up to date");
}
