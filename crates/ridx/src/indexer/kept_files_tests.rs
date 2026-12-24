/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::indexer::last_good::{settle_after_check, Checked, STALE_DIR};
use serde_json::json;
use std::time::SystemTime;

/// By its path without links, as `ridx index` has it: on macOS temporary directories are behind one.
fn kept(builder: IndexBuilder, dir: &Path, out: &str) -> KeptFiles {
    let dir = dir.canonicalize().unwrap();
    KeptFiles::new(builder, &dir.join("target/ridx_cargo/dev-1"), &dir.join(out), &dir)
}

fn of_mitts(dir: &Path) -> KeptFiles {
    kept(IndexBuilder::Mitts, dir, "target/ridx")
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = files(dir).map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn test_only_a_run_of_mitts_keeps_files_and_each_index_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let place = dir.path().canonicalize().unwrap().join("target/ridx_cargo/dev-1");
    assert!(kept(IndexBuilder::Cargo, dir.path(), "target/ridx").envs().is_empty());
    let (own, other) = (of_mitts(dir.path()), kept(IndexBuilder::Mitts, dir.path(), "elsewhere"));
    assert_eq!(own.dir, place.join("ridx-kept"));
    assert_eq!(own.envs()[0], (KEEP_DIR_ENV.to_string(), own.dir.display().to_string()));
    assert_eq!(other.dir.parent(), Some(place.as_path()));
    assert_ne!(other.dir, own.dir);
    assert_ne!(of_mitts(dir.path()).run, own.run);
}

/// Mitts gives a crate behind a procedural macro another name in each run. Every such crate was in the index once for each
/// run, and once more after one of Cargo.
#[test]
fn test_a_unit_is_in_the_index_once_whatever_mitts_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let variant = dir.path().join("target/ridx/variants/dev");
    let (deps, stale) = (variant.join(".deps"), variant.join(STALE_DIR));
    fs::create_dir_all(&deps).unwrap();
    let record = |krate: &str, hash: &str, run: &KeptFiles| {
        let shard = variant.join(format!("{krate}-{hash}.ridx"));
        fs::write(&shard, krate).unwrap();
        let record = json!({ "name": krate, "target_kind": "lib", "source_root": krate, "object_path": shard.display().to_string(), "run": run.run });
        for name in [format!("{krate}-{hash}.json"), format!("{krate}.json")] {
            fs::write(deps.join(name), record.to_string()).unwrap();
        }
    };
    let settle = |run: &KeptFiles, ok: bool| {
        run.set_older_aside(&variant);
        settle_after_check(&variant, &Checked::since(SystemTime::UNIX_EPOCH, ok), &Default::default(), &stale, None);
        let _ = fs::remove_dir_all(&stale);
        let mut shards = names(&variant);
        shards.retain(|name| name.ends_with(".ridx"));
        shards
    };
    let cargos = kept(IndexBuilder::Cargo, dir.path(), "target/ridx");
    for krate in ["app", "serde"] {
        record(krate, "0", &cargos);
    }
    assert_eq!(settle(&cargos, true), ["app-0.ridx", "serde-0.ridx"]);

    let first = of_mitts(dir.path());
    assert_eq!(settle(&first, false), ["app-0.ridx", "serde-0.ridx"], "it compiled nothing");
    record("app", "1", &first);
    record("serde", "1", &first);
    assert_eq!(settle(&first, true), ["app-1.ridx", "serde-1.ridx"]);

    // `app` does not compile now, and keeps its index.
    let second = of_mitts(dir.path());
    record("serde", "2", &second);
    assert_eq!(settle(&second, false), ["app-1.ridx", "serde-2.ridx"]);
    assert_eq!(names(&deps), ["app-1.json", "app.json", "serde-2.json", "serde.json"]);
}

#[test]
fn test_files_no_unit_names_go_after_a_run() {
    let dir = tempfile::tempdir().unwrap();
    let kept_files = of_mitts(dir.path());
    let variant = dir.path().join("target/ridx/variants/dev");
    fs::create_dir_all(variant.join(".deps")).unwrap();
    for made in ["libs/00000000000000a1", "libs/00000000000000b2", "libs/00000000000000c3", "build/gen-1/out", "build/gone-1/out"] {
        fs::create_dir_all(kept_files.dir.join(made)).unwrap();
    }
    let record = |file: &str, run: &str| {
        let libs = format!("dependency={}", kept_files.dir.join("libs").join(run).display());
        let out = kept_files.dir.join("build").join("gen-1").join("out").display().to_string();
        fs::write(variant.join(".deps").join(file), json!({ "compiler_args": ["-L", libs], "env": { "OUT_DIR": out } }).to_string()).unwrap();
    };
    record("a-1.json", "00000000000000c3");
    // Of a unit that did not compile since.
    record("b-1.json", "00000000000000a1");
    kept_files.sweep(&variant);
    assert_eq!(names(&kept_files.dir.join("libs")), ["00000000000000a1", "00000000000000c3"]);
    assert_eq!(names(&kept_files.dir.join("build")), ["gen-1"]);

    // An index of Cargo names none, once every unit is its own.
    let cargos = kept(IndexBuilder::Cargo, dir.path(), "target/ridx");
    fs::write(variant.join(".deps/a-1.json"), "{}").unwrap();
    cargos.sweep(&variant);
    assert_eq!(names(&cargos.dir.join("libs")), ["00000000000000a1"]);
    fs::write(variant.join(".deps/b-1.json"), "{}").unwrap();
    cargos.sweep(&variant);
    assert!(!cargos.dir.exists());
}

/// An index with other features, or of another branch's `Cargo.lock`, is taken again as it is.
#[test]
fn test_an_index_that_is_not_the_active_one_leads_to_its_generated_files_too() {
    let dir = tempfile::tempdir().unwrap();
    // A run for the variant `id`, which has a script of its own and one all of them have.
    let index = |builder: IndexBuilder, id: &str, day: u64| {
        let kept_files = kept(builder, dir.path(), "target/ridx");
        let variant = dir.path().join("target/ridx/variants").join(id);
        fs::create_dir_all(variant.join(".deps")).unwrap();
        let made = [format!("libs/{id}"), format!("build/gen-{id}/out"), "build/gen-0/out".to_string()].map(|made| kept_files.dir.join(made));
        let of_mitts = builder == IndexBuilder::Mitts;
        for dir in made.iter().filter(|_| of_mitts) {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(variant.join(".deps/app-1.json"), if of_mitts { json!(made.map(|dir| dir.display().to_string())).to_string() } else { "{}".to_string() }).unwrap();
        kept_files.sweep(&variant);
        if let Ok(list) = fs::File::options().write(true).open(variant.join(NEEDED)) {
            list.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(day * 86_400)).unwrap();
        }
        (names(&kept_files.dir.join("build")), names(&kept_files.dir.join("libs")))
    };
    let has = |build: &[&str], libs: &[&str]| (build.iter().map(ToString::to_string).collect::<Vec<_>>(), libs.iter().map(ToString::to_string).collect::<Vec<_>>());
    assert_eq!(index(IndexBuilder::Mitts, "a", 1), has(&["gen-0", "gen-a"], &["a"]));
    assert_eq!(index(IndexBuilder::Mitts, "b", 2), has(&["gen-0", "gen-a", "gen-b"], &["a", "b"]));
    assert_eq!(index(IndexBuilder::Mitts, "b", 3), has(&["gen-0", "gen-a", "gen-b"], &["a", "b"]), "again");
    assert_eq!(index(IndexBuilder::Mitts, "c", 4), has(&["gen-0", "gen-a", "gen-b", "gen-c"], &["b", "c"]), "the libraries of the two latest");

    // Once Cargo made it, an index needs none, and one that is gone needs none either.
    assert_eq!(index(IndexBuilder::Cargo, "c", 5), has(&["gen-0", "gen-a", "gen-b"], &["b"]));
    fs::remove_dir_all(dir.path().join("target/ridx/variants/a")).unwrap();
    assert_eq!(index(IndexBuilder::Cargo, "b", 6), has(&[], &[]));
    assert!(!kept(IndexBuilder::Cargo, dir.path(), "target/ridx").dir.exists());
}

/// `ridx index` tells of the crates standing in from the files the driver left; with Mitts it leaves them here.
#[test]
fn test_a_crate_stands_in_until_the_next_run() {
    let dir = tempfile::tempdir().unwrap();
    for next in [IndexBuilder::Mitts, IndexBuilder::Cargo] {
        let of_run = of_mitts(dir.path());
        fs::create_dir_all(&of_run.dir).unwrap();
        fs::write(of_run.dir.join("ridx-stand-in-broken-1a.rs"), "").unwrap();
        fs::write(of_run.dir.join("broken-1a.d"), "ridx-stand-in-broken-1a.rs").unwrap();
        for place in ["target/ridx_cargo", "target/ridx_cargo/dev-1"] {
            assert_eq!(super::super::stand_ins::active(&dir.path().join(place)), ["broken"], "{place}");
        }
        kept(next, dir.path(), "target/ridx");
        assert!(super::super::stand_ins::active(&dir.path().join("target/ridx_cargo")).is_empty(), "{next}");
    }
}

#[test]
fn test_the_driver_is_told_what_the_builder_was_started_with() {
    // Others change the environment.
    let _lock = crate::indexer::tests::lock_indexer_test();
    let vars = |vars: &[(&str, &str)]| vars.iter().map(|(name, value)| (OsString::from(name), OsString::from(value))).collect::<Vec<_>>();
    let set = vec![("SET".into(), Some("1".into())), ("OWN".into(), Some("2".into())), ("GONE".into(), None)];
    assert_eq!(overlaid(vars(&[("OWN", "1"), ("GONE", "1"), ("LEFT", "1")]), set), vars(&[("LEFT", "1"), ("SET", "1"), ("OWN", "2")]));

    let given = |cmd: &Command| cmd.get_envs().find(|(name, _)| *name == GIVEN_ENV).and_then(|(_, value)| value).map(|value| value.to_str().unwrap().to_string());
    let mut cmd = Command::new("mitts");
    tell_given(cmd.env("SET", "1"));
    assert_eq!(given(&cmd), None, "of Cargo, which keeps its files");
    tell_given(cmd.env(KEEP_DIR_ENV, "/kept"));
    let mut now = vars(&[("SET", "1"), ("ADDED", "1")]);
    now.extend(std::env::vars_os());
    assert_eq!(ridx_format::added_env(&given(&cmd).unwrap(), now), ["ADDED"]);
}
