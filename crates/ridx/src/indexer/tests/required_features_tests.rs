/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Targets behind features the check leaves off, which a check of their own compiles after it.

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::direct::args::recorded_out_dir;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::{IndexBuilder, IndexOptions};
use ridx_format::WorkspaceIndex;
use std::path::{Path, PathBuf};

/// Cargo has compiled `dep` when it checks `ui`, and does not again: its uses in `ui` named no crate of the index, and
/// the SCIP file had them under another symbol than the uses elsewhere.
#[test]
fn test_a_target_behind_a_feature_names_the_crates_it_uses() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_required_features");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(
        &ws,
        "Cargo.toml",
        "[workspace]\nmembers = [\"dep\"]\n[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[features]\nui = []\n[dependencies]\ndep = { path = \"dep\" }\n[[bin]]\nname = \"ui\"\nrequired-features = [\"ui\"]\n",
    );
    write(&ws, "src/lib.rs", "pub fn app() -> u32 {\n    dep::x()\n}\n");
    write(&ws, "src/bin/ui.rs", "fn main() {\n    println!(\"{}\", app::app() + dep::x());\n}\n");
    write(&ws, "dep/Cargo.toml", "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&ws, "dep/src/lib.rs", "pub fn x() -> u32 {\n    1\n}\n");

    let variant = try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index").variant_out_dir;
    let index = WorkspaceIndex::open(&variant).unwrap();
    let ui = index.readers().iter().find(|reader| reader.crate_name() == "ui").expect("the shard of `ui`");
    let of = |krate: &str| {
        let uses = ui.references().iter().filter(|r| ui.get_str(r.target_path_offset()).split("::").next() == Some(krate));
        uses.map(|r| index.unit_match().readers_for_unit(ui.target_unit(r)).map(|found| index.readers()[found[0]].crate_version())).collect::<Vec<_>>()
    };
    let uses = of("dep");
    assert!(!uses.is_empty() && uses.iter().all(|version| *version == Some("0.1.0")), "{uses:?}");
}

/// A library with a program behind a feature, which uses a module of the library behind the same feature.
struct Tool<'a> {
    builder: IndexBuilder,
    program: &'a str,
    ws: PathBuf,
    cas: PathBuf,
    driver: &'a Path,
}

const LIB: &str = "#[cfg(feature = \"cli\")]\npub mod cli;\npub fn plain() {}\n";
const CLI: &str = "pub fn run() {\n    helper();\n}\nfn helper() {\n    crate::plain();\n}\n";

impl<'a> Tool<'a> {
    fn new(dir: &Path, builder: IndexBuilder, program: &'a str, driver: &'a Path) -> Self {
        let ws = dir.canonicalize().unwrap().join(format!("{builder}-{program}"));
        let manifest = "[package]\nname = \"tool\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n[features]\ncli = []\n";
        write(&ws, "Cargo.toml", &format!("{manifest}[[bin]]\nname = \"{program}\"\npath = \"src/main.rs\"\nrequired-features = [\"cli\"]\n"));
        write(&ws, "src/main.rs", "fn main() {\n    tool::cli::run();\n    tool::plain();\n}\n");
        write(&ws, "tests/it.rs", "#[test]\nfn it() {\n    tool::plain();\n}\n");
        write(&ws, "src/lib.rs", LIB);
        write(&ws, "src/cli.rs", CLI);
        Self { builder, program, ws, cas: dir.join("cas"), driver }
    }

    /// Indexes the workspace after the edit `case` of `file`, and asks where names lead and where items are used. All its
    /// targets are to be there, `tests` among them, and those of `saved` compiled last by a save, without the builder.
    fn index(&self, case: &str, (file, text): (&str, &str), tests: &[&str], saved: &[&str]) {
        write(&self.ws, file, text);
        let options = IndexOptions { builder: Some(self.builder), ..index_opts(&self.ws, &self.cas, self.driver) };
        let variant = try_run_indexing(options).expect("index").variant_out_dir;
        let case = format!("`{}` with {}: {case}", self.program, self.builder);
        let named = |targets: &[&str]| {
            let mut targets: Vec<String> = targets.iter().map(|target| target.replace("program", self.program)).collect();
            targets.sort();
            targets
        };
        let (all, alone) = targets(&variant);
        assert_eq!(all, named(&[&["program bin", "tool lib", "tool lib", "tool test"], tests].concat()), "{case}");
        assert_eq!(alone, named(saved), "{case}");

        let index = WorkspaceIndex::open(&variant).unwrap();
        let line = |file: &str, line: u32| fs::read_to_string(self.ws.join(file)).unwrap().lines().nth(line as usize - 1).unwrap().trim().to_string();
        let place = |file: &str, text: &str| {
            let path = self.ws.join(file);
            let at = fs::read_to_string(&path).unwrap().lines().enumerate().find_map(|(i, line)| Some((i as u32 + 1, line.find(text)? as u32 + 1)));
            (path.to_str().unwrap().to_string(), at.unwrap())
        };
        let leads = |file: &str, text: &str| {
            let (path, (row, column)) = place(file, text);
            index.find_definition_at(&path, row, column).map(|found| line(found.file, found.start_line)).unwrap_or_default()
        };
        assert_eq!(leads("src/main.rs", "run();"), "pub fn run() {", "{case}");
        assert_eq!(leads("src/cli.rs", "helper();"), "fn helper() {", "{case}");
        let uses = |file: &str, text: &str| {
            let (path, (row, column)) = place(file, text);
            let found = index.find_references_at(&path, row, column).map(|found| found.references).unwrap_or_default();
            let mut uses: Vec<String> = found.iter().map(|used| line(used.file, used.span.start_line())).collect();
            uses.sort();
            uses
        };
        assert_eq!(uses("src/cli.rs", "run() {"), ["tool::cli::run();"], "{case}");
        assert_eq!(uses("src/lib.rs", "plain() {}"), ["crate::plain();", "tool::plain();", "tool::plain();"], "{case}");
    }
}

/// The targets in the index as `name kind`, one for each shard, and those compiled last without the builder.
fn targets(variant: &Path) -> (Vec<String>, Vec<String>) {
    let (mut all, mut alone) = (Vec::new(), Vec::new());
    for path in fs::read_dir(variant.join(".deps")).unwrap().flatten().map(|entry| entry.path()) {
        let record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        // A unit has up to three records, one of them named after its shard.
        let shard = PathBuf::from(record["object_path"].as_str().unwrap());
        if record["is_dependency"] == true || shard.file_stem() != path.file_stem() {
            continue;
        }
        assert!(shard.is_file(), "{}", shard.display());
        let target = format!("{} {}", record["name"].as_str().unwrap(), record["target_kind"].as_str().unwrap());
        let args: Vec<String> = serde_json::from_value(record["compiler_args"].clone()).unwrap();
        alone.extend(recorded_out_dir(&args).filter(|dir| dir.ends_with("target/ridx-direct/deps")).map(|_| target.clone()));
        all.push(target);
    }
    all.sort();
    alone.sort();
    (all, alone)
}

/// The library as the program has it, with the feature, was in the index only when the program had its name. The program
/// went when the check with the feature could not compile it, and for a program with a name of its own each save of the
/// library ran the builder.
#[test]
fn test_a_program_behind_a_feature_keeps_its_index_and_its_library() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_required_features_kept");
    let _env = [EnvGuard::set("MITTS_CACHE_DIR", dir.0.join("mitts")), EnvGuard::set("RUSTC_WRAPPER", "")];
    for (builder, program) in [(IndexBuilder::Cargo, "tool"), (IndexBuilder::Cargo, "ui"), (IndexBuilder::Mitts, "tool"), (IndexBuilder::Mitts, "ui")] {
        let tool = Tool::new(&dir.0, builder, program, &driver);
        tool.index("new", ("src/lib.rs", LIB), &["it test"], &[]);
        let all = ["program bin", "tool lib", "tool lib", "tool test", "it test"];
        tool.index("a save", ("src/lib.rs", &format!("{LIB}pub fn more() {{}}\n")), &["it test"], &all);
        tool.index("a save behind the feature", ("src/cli.rs", &format!("// Moved.\n{CLI}")), &["it test"], &all);
        let broken = CLI.replace("helper();", "missing();\n    helper();");
        tool.index("broken behind the feature", ("src/cli.rs", &broken), &["it test"], &all);
        // A new target is for the builder, which cannot compile the program now.
        let both = ["it test", "more test"];
        tool.index("a new test", ("tests/more.rs", ""), &both, &["program bin"]);
        tool.index("a save of what is broken", ("src/cli.rs", &format!("{broken}pub fn last() {{}}\n")), &both, &["program bin", "tool lib"]);
        tool.index("mended", ("src/cli.rs", CLI), &both, &[]);
        tool.index("a save after that", ("src/lib.rs", &format!("{LIB}pub fn again() {{}}\n")), &both, &[&all[..], &["more test"]].concat());
    }
}

/// The library as `show` has it, with a feature of its own, is not in the index: a save of the library leaves it as it was,
/// and `show` was to be compiled against that.
#[test]
fn test_an_example_behind_a_feature_sees_what_a_save_added_to_its_library() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_required_features_example");
    let _env = [EnvGuard::set("MITTS_CACHE_DIR", dir.0.join("mitts")), EnvGuard::set("RUSTC_WRAPPER", "")];
    for builder in [IndexBuilder::Cargo, IndexBuilder::Mitts] {
        let ws = dir.0.canonicalize().unwrap().join(builder.to_string());
        let manifest = "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n[features]\ndemo = []\n";
        write(&ws, "Cargo.toml", &format!("{manifest}[[example]]\nname = \"show\"\nrequired-features = [\"demo\"]\n"));
        let more = "pub fn plain() {}\npub fn added() {}\n";
        for (library, used, line) in [("pub fn plain() {}\n", "plain", 1), (more, "plain", 1), (more, "added", 2)] {
            write(&ws, "src/lib.rs", library);
            write(&ws, "examples/show.rs", &format!("fn main() {{\n    base::{used}();\n}}\n"));
            let options = IndexOptions { builder: Some(builder), ..index_opts(&ws, &dir.0.join("cas"), &driver) };
            let index = WorkspaceIndex::open(&try_run_indexing(options).expect("index").variant_out_dir).unwrap();
            let found = index.find_references_at(ws.join("src/lib.rs").to_str().unwrap(), line, 8).expect("the function");
            let uses: Vec<(&str, u32)> = found.references.iter().map(|used| (used.file, used.span.start_line())).collect();
            assert_eq!(uses, [("examples/show.rs", 2)], "{builder}: the uses of `{used}`");
        }
    }
}
