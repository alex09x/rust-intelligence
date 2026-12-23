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
use std::path::{Path, PathBuf};

const APP: &str = "#[derive(mac::Named)]\npub struct App;\npub fn app() -> u32 {\n    gen::made()\n}\n";
const MADE: &str = "include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\n";

/// `app` uses a function the build script of `gen` writes, and a derive macro of `mac`. `ui` of `tool`, a target behind a
/// feature, uses what its own build script writes.
struct Sample {
    ws: PathBuf,
    cas: PathBuf,
    mitts: PathBuf,
    driver: PathBuf,
    _env: [EnvGuard; 5],
}

impl Sample {
    /// In the directory `dir`. With `CARGO_INCREMENTAL=0` in place of 1, Mitts names a crate after its text.
    fn new(dir: &Path, driver: PathBuf, incremental: &str) -> Self {
        let (ws, cas, mitts) = (dir.canonicalize().unwrap().join("ws"), dir.join("cas"), dir.join("mitts"));
        let env = [
            EnvGuard::set("RIDX_CACHE_DIR", &cas),
            EnvGuard::set("MITTS_CACHE_DIR", &mitts),
            EnvGuard::set("CARGO_INCREMENTAL", incremental),
            // `sccache` of the user's configuration refuses to run with `CARGO_INCREMENTAL=1`.
            EnvGuard::set("RUSTC_WRAPPER", ""),
            // Of this repository's configuration: with `-C prefer-dynamic`, Mitts 0.6.9 runs no build script.
            EnvGuard::remove("RUSTFLAGS"),
        ];

        write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"gen\", \"mac\", \"tool\"]\nresolver = \"2\"\n");
        let package =
            |name: &str, rest: &str| write(&ws, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{rest}"));
        package("app", "[dependencies]\ngen = { path = \"../gen\" }\nmac = { path = \"../mac\" }\n");
        package("gen", "");
        package("mac", "[lib]\nproc-macro = true\n");
        package("tool", "[features]\nui = []\n[[bin]]\nname = \"ui\"\nrequired-features = [\"ui\"]\n");
        write(&ws, "app/src/lib.rs", APP);
        write(&ws, "mac/src/lib.rs", "#[proc_macro_derive(Named)]\npub fn named(_: proc_macro::TokenStream) -> proc_macro::TokenStream {\n    Default::default()\n}\n");
        write(&ws, "tool/src/bin/ui.rs", &format!("{MADE}fn main() {{\n    made();\n}}\n"));
        let sample = Self { ws, cas, mitts, driver, _env: env };
        sample.write_gen("");
        for package in ["gen", "tool"] {
            sample.write_build_script(package, 1);
        }
        sample
    }

    fn write_gen(&self, more: &str) {
        write(&self.ws, "gen/src/lib.rs", &format!("{MADE}{more}"));
    }

    /// Only the builder runs a build script: a change of one has the next run be one of the builder.
    fn write_build_script(&self, package: &str, version: u32) {
        let text = format!("fn main() {{\n    let made = std::path::Path::new(&std::env::var(\"OUT_DIR\").unwrap()).join(\"made.rs\");\n    std::fs::write(made, \"pub fn made() -> u32 {{ {version} }}\\n\").unwrap();\n}}\n");
        write(&self.ws, &format!("{package}/build.rs"), &text);
    }

    /// Indexes the workspace, and returns the crates of the index and the runs that named them.
    fn index(&self, builder: IndexBuilder) -> (Vec<String>, BTreeSet<String>) {
        let variant = try_run_indexing(IndexOptions { builder: Some(builder), ..index_opts(&self.ws, &self.cas, &self.driver) }).expect("index").variant_out_dir;
        // What a build left, the next one of any project deletes.
        let _ = fs::remove_dir_all(&self.mitts);
        let index = ridx_format::WorkspaceIndex::open(&variant).expect("open");
        for (file, line, column) in [("app/src/lib.rs", 4, 10), ("tool/src/bin/ui.rs", 3, 5)] {
            let made = index.find_definition_at(self.ws.join(file).to_str().unwrap(), line, column).unwrap_or_else(|| panic!("no definition of `made` in {file}")).file.to_string();
            assert!(self.ws.join(&made).is_file(), "the definition of `made` in {file} is in {made}");
        }
        units(&variant)
    }

    /// The server's answer to a diagnostic pull for an unsaved text.
    fn pull(&self) {
        let typed = APP.replace("gen::made()", "gen::made() + \"\"");
        let session = build_session_index(&self.ws, &self.ws.join("target/ridx/sessions/1-1"), &[(self.ws.join("app/src/lib.rs"), typed)]).expect("session");
        assert!(session.report.messages.iter().any(|message| message.to_string().contains("E0277")), "{:?}", session.report.messages);
    }

    /// Whether the index has files of its own in place of what the builder deletes.
    fn keeps(&self) -> bool {
        fs::read_dir(self.ws.join("target/ridx_cargo")).unwrap().flatten().any(|dir| dir.path().join(ridx_format::KEEP_DIR_NAME).exists())
    }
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

/// The driver, where Mitts is installed too.
fn driver() -> Option<PathBuf> {
    find_driver_binary().filter(|_| std::process::Command::new("mitts").arg("--version").output().is_ok())
}

#[test]
fn test_an_index_of_mitts_outlives_its_build() {
    let _lock = lock_indexer_test();
    let Some(driver) = driver() else { return };
    let dir = new_test_dir("ridx_mitts_index");
    let sample = Sample::new(&dir.0, driver, "1");
    let cargo = || BTreeSet::from(["Cargo".to_string()]);

    let (cargos, runs) = sample.index(IndexBuilder::Cargo);
    assert_eq!((runs, sample.keeps()), (cargo(), false));

    sample.write_build_script("gen", 2);
    let (crates, first) = sample.index(IndexBuilder::Mitts);
    assert_eq!(crates, ["app", "app", "build_script_build", "gen", "gen", "mac", "mac", "ui"], "a library, its tests, and the build script");
    assert!(first.len() == 1 && first != cargo() && sample.keeps(), "{first:?}");
    sample.pull();
    sample.write_gen("pub fn saved() {}\n");
    assert_eq!(sample.index(IndexBuilder::Mitts), (crates.clone(), first.clone()), "a save is compiled without Mitts");
    sample.pull();

    sample.write_build_script("gen", 3);
    let (again, second) = sample.index(IndexBuilder::Mitts);
    assert_eq!(again, crates, "each crate is in the index once");
    assert!(second.len() == 1 && second.is_disjoint(&first), "{second:?}");
    sample.pull();

    // Mitts leaves `app` out, which keeps the index and the libraries it has of the run before.
    sample.write_gen("pub fn broken() -> u32 { \"\" }\n");
    sample.write_build_script("gen", 4);
    let (again, third) = sample.index(IndexBuilder::Mitts);
    assert_eq!(again, crates);
    assert!(third.len() == 2 && third.is_superset(&second), "{third:?}");
    sample.write_gen("pub fn mended() -> u32 { 0 }\n");
    assert_eq!(sample.index(IndexBuilder::Mitts), (crates, third), "compiled without Mitts too");
    sample.pull();

    sample.write_build_script("gen", 5);
    assert_eq!(sample.index(IndexBuilder::Cargo), (cargos, cargo()));
    assert!(!sample.keeps(), "Cargo keeps its files");
    sample.pull();
}

/// Mitts names a crate after its text: `app`, left out behind a broken `gen`, knows the library of `gen` by the name it had
/// before. The edit that mended `gen` compiled `app` without that library, and the index lost what `app` uses of it.
#[test]
fn test_a_library_with_another_name_is_left_to_mitts() {
    let _lock = lock_indexer_test();
    let Some(driver) = driver() else { return };
    let dir = new_test_dir("ridx_mitts_names");
    let sample = Sample::new(&dir.0, driver, "0");
    let (crates, first) = sample.index(IndexBuilder::Mitts);
    sample.write_gen("pub fn broken() -> u32 { \"\" }\n");
    sample.write_build_script("gen", 2);
    let (again, second) = sample.index(IndexBuilder::Mitts);
    assert_eq!(again, crates);
    assert!(second.len() == 2 && second.is_superset(&first), "{second:?}");

    sample.write_gen("pub fn mended() -> u32 { 0 }\n");
    let (again, third) = sample.index(IndexBuilder::Mitts);
    assert_eq!(again, crates);
    assert!(third.len() == 1 && third.is_disjoint(&second), "{third:?}");
    sample.pull();

    // `cargo metadata` runs the wrapper, and fails; the check has the driver in its place.
    let _wrapper = EnvGuard::set("RUSTC_WRAPPER", "ridx-no-such-wrapper");
    sample.write_build_script("gen", 3);
    assert_eq!(sample.index(IndexBuilder::Cargo).1, BTreeSet::from(["Cargo".to_string()]), "none is left of Mitts");
}
