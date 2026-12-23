/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An index built with Mitts. A build of Mitts leaves neither the files its build scripts wrote nor the libraries it
//! compiled the crates against, and names some crates anew in each run (issue #102).

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::session::build_session_index;
use crate::indexer::{IndexBuilder, IndexOptions};
use std::collections::BTreeSet;
use std::path::Path;

const APP: &str = "#[derive(mac::Named)]\npub struct App;\npub fn app() -> u32 {\n    gen::made()\n}\n";

/// `app` uses a function the build script of `gen` writes, and a derive macro of `mac`.
fn write_workspace(ws: &Path) {
    write(ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"gen\", \"mac\"]\nresolver = \"2\"\n");
    for (name, rest) in [("app", "[dependencies]\ngen = { path = \"../gen\" }\nmac = { path = \"../mac\" }\n"), ("gen", ""), ("mac", "[lib]\nproc-macro = true\n")] {
        write(ws, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{rest}"));
    }
    write(ws, "app/src/lib.rs", APP);
    write(ws, "gen/src/lib.rs", "include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\n");
    write_build_script(ws, 1);
    write(ws, "mac/src/lib.rs", "#[proc_macro_derive(Named)]\npub fn named(_: proc_macro::TokenStream) -> proc_macro::TokenStream {\n    Default::default()\n}\n");
}

/// Only the builder runs a build script: a change of one has the next run be one of the builder.
fn write_build_script(ws: &Path, version: u32) {
    let text = format!("fn main() {{\n    let made = std::path::Path::new(&std::env::var(\"OUT_DIR\").unwrap()).join(\"made.rs\");\n    std::fs::write(made, \"pub fn made() -> u32 {{ {version} }}\\n\").unwrap();\n}}\n");
    write(ws, "gen/build.rs", &text);
}

/// The crates with a shard in `variant`, one for each shard, and the runs the records name.
fn units(variant: &Path) -> (Vec<String>, BTreeSet<String>) {
    let files = |dir: &Path, extension: &str| {
        let files = fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path());
        files.filter(|path| path.extension().is_some_and(|other| other == extension)).collect::<Vec<_>>()
    };
    let mut crates: Vec<String> = files(variant, "ridx").iter().map(|shard| ridx_format::IndexReader::open(shard).unwrap().crate_name().to_string()).collect();
    crates.sort();
    let run = |record: &PathBuf| serde_json::from_slice::<serde_json::Value>(&fs::read(record).unwrap()).unwrap()["run"].as_str().unwrap_or("Cargo").to_string();
    (crates, files(&variant.join(".deps"), "json").iter().map(run).collect())
}

#[test]
fn test_an_index_of_mitts_outlives_its_build() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    if std::process::Command::new("mitts").arg("--version").output().is_err() {
        return;
    }
    let dir = new_test_dir("ridx_mitts_index");
    let (ws, cas, mitts) = (dir.0.canonicalize().unwrap().join("ws"), dir.0.join("cas"), dir.0.join("mitts"));
    let (_cas, _mitts) = (EnvGuard::set("RIDX_CACHE_DIR", &cas), EnvGuard::set("MITTS_CACHE_DIR", &mitts));
    // Of this repository's configuration: with `-C prefer-dynamic`, Mitts 0.6.8 cannot run a build script.
    let _flags = EnvGuard::remove("RUSTFLAGS");
    write_workspace(&ws);
    let (app, gen) = (ws.join("app/src/lib.rs"), ws.join("gen/src/lib.rs"));

    let index = |builder: IndexBuilder| {
        let variant = try_run_indexing(IndexOptions { builder: Some(builder), ..index_opts(&ws, &cas, &driver) }).expect("index").variant_out_dir;
        // What a build left, the next one of any project deletes.
        let _ = fs::remove_dir_all(&mitts);
        let opened = ridx_format::WorkspaceIndex::open(&variant).expect("open");
        let made = opened.find_definition_at(app.to_str().unwrap(), 4, 10).expect("gen::made").file.to_string();
        assert!(ws.join(&made).is_file(), "the definition is in {made}");
        units(&variant)
    };
    let pull = || {
        let typed = APP.replace("gen::made()", "gen::made() + \"\"");
        let session = build_session_index(&ws, &ws.join("target/ridx/sessions/1-1"), &[(app.clone(), typed)]).expect("session");
        assert!(session.report.messages.iter().any(|message| message.to_string().contains("E0277")), "{:?}", session.report.messages);
    };
    let kept = || fs::read_dir(ws.join("target/ridx_cargo")).unwrap().flatten().any(|dir| dir.path().join(ridx_format::KEEP_DIR_NAME).exists());
    let cargo = || BTreeSet::from(["Cargo".to_string()]);

    let (cargos, runs) = index(IndexBuilder::Cargo);
    assert_eq!((runs, kept()), (cargo(), false));

    write_build_script(&ws, 2);
    let (crates, first) = index(IndexBuilder::Mitts);
    assert_eq!(crates, ["app", "app", "build_script_build", "gen", "gen", "mac", "mac"], "a library, its tests, and the build script");
    assert!(first.len() == 1 && first != cargo() && kept(), "{first:?}");
    pull();
    let text = fs::read_to_string(&gen).unwrap();
    fs::write(&gen, format!("{text}pub fn saved() {{}}\n")).unwrap();
    assert_eq!(index(IndexBuilder::Mitts), (crates.clone(), first.clone()), "a save is compiled without Mitts");
    pull();

    write_build_script(&ws, 3);
    let (again, second) = index(IndexBuilder::Mitts);
    assert_eq!(again, crates, "each crate is in the index once");
    assert!(second.len() == 1 && second.is_disjoint(&first), "{second:?}");
    pull();

    // Mitts leaves `app` out, which keeps the index and the libraries it has of the run before.
    fs::write(&gen, format!("{text}pub fn broken() -> u32 {{ \"\" }}\n")).unwrap();
    write_build_script(&ws, 4);
    let (again, third) = index(IndexBuilder::Mitts);
    assert_eq!(again, crates);
    assert!(third.len() == 2 && third.is_superset(&second), "{third:?}");
    fs::write(&gen, format!("{text}pub fn mended() -> u32 {{ 0 }}\n")).unwrap();
    assert_eq!(index(IndexBuilder::Mitts), (crates, third), "compiled without Mitts too");
    pull();

    write_build_script(&ws, 5);
    assert_eq!(index(IndexBuilder::Cargo), (cargos, cargo()));
    assert!(!kept(), "Cargo keeps its files");
    pull();
}
