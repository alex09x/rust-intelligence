/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A small workspace for tests that index it after one edit and another. Each item has a name of its own there, so the text
//! itself says what the index has to answer: an item is used at each place where its name stands.

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::direct::published_variant;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::{IndexBuilder, IndexOptions};
use ridx_format::WorkspaceIndex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::SystemTime;

pub(super) struct Sample {
    pub(super) ws: PathBuf,
    pub(super) cas: PathBuf,
    pub(super) driver: PathBuf,
    pub(super) builder: IndexBuilder,
    /// The files whose text no unit of the index has.
    pub(super) hidden: &'static [&'static str],
    /// Whether it is indexed with `--all-features`.
    pub(super) all_features: bool,
}

/// A place in the workspace: the file, the line and the column.
type Place = (String, u32, u32);

/// Runs `test` with each builder that is installed, side by side.
pub(super) fn with_each_builder(test: impl Fn(IndexBuilder) + Sync) {
    let test = &test;
    std::thread::scope(|scope| {
        for builder in [IndexBuilder::Cargo, IndexBuilder::Mitts].into_iter().filter(|builder| is_installed(*builder)) {
            scope.spawn(move || test(builder));
        }
    });
}

pub(super) const BASE: &str = "pub fn low() {}\n";
pub(super) const MID: &str = "#[cfg(feature = \"more\")]\npub mod more;\npub fn middle() {\n    base::low();\n}\n";
/// Only the library with the feature has this file, and no target in the index but `ui` and its like ask for the feature.
pub(super) const MORE: &str = "pub fn further() {\n    base::low();\n}\n";
pub(super) const APP: &str = "pub fn upper() {\n    facade::middle();\n}\n";
pub(super) const PLAIN: &str = "#[test]\nfn plain() {\n    app::upper();\n}\n";
/// The parser stops at it, and the driver has nothing to index.
pub(super) const UNCLOSED: &str = "fn open( {\n";

/// The text of a target behind the feature, which calls `base::{function}`.
pub(super) fn user(function: &str) -> String {
    format!("fn main() {{\n    app::upper();\n    mid::more::further();\n    facade::middle();\n    base::{function}();\n}}\n")
}

/// Files, each with the text it gets.
pub(super) type Edit<'a> = &'a [(&'a str, &'a str)];

/// A manifest that has `rest` after the name of the package.
pub(super) fn package(name: &str, rest: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}")
}

impl Sample {
    /// A program, a test with the name of its package, an example and a benchmark behind a feature, which turns on one of
    /// `mid`. `facade` gives the items of `mid` under a path of its own.
    pub(super) fn behind_features(dir: &TestDir, driver: &Path, builder: IndexBuilder) -> Self {
        let sample = Self::new(dir, driver, builder, &["mid/src/more.rs"]);
        let write = |file: &str, text: &str| write(&sample.ws, file, text);
        let dependencies = ["base", "mid", "facade"].map(|name| format!("{name} = {{ path = \"../{name}\" }}\n")).concat();
        let mut app = package("app", &format!("[features]\nextra = [\"mid/more\"]\n[dependencies]\n{dependencies}"));
        for (kind, name, file) in [("bin", "ui", "src/ui.rs"), ("test", "app", "tests/app.rs"), ("example", "show", "examples/show.rs"), ("bench", "speed", "benches/speed.rs")] {
            app.push_str(&format!("[[{kind}]]\nname = \"{name}\"\npath = \"{file}\"\nrequired-features = [\"extra\"]\n"));
            write(&format!("app/{file}"), &user("low"));
        }
        write("Cargo.toml", "[workspace]\nresolver = \"2\"\nmembers = [\"base\", \"mid\", \"facade\", \"app\"]\n");
        write("base/Cargo.toml", &package("base", ""));
        write("mid/Cargo.toml", &package("mid", "[features]\nmore = []\n[dependencies]\nbase = { path = \"../base\" }\n"));
        write("facade/Cargo.toml", &package("facade", "[dependencies]\nmid = { path = \"../mid\" }\n"));
        write("app/Cargo.toml", &app);
        for (file, text) in [
            ("base/src/lib.rs", BASE),
            ("mid/src/lib.rs", MID),
            ("mid/src/more.rs", MORE),
            ("facade/src/lib.rs", "pub use mid::*;\n"),
            ("app/src/lib.rs", APP),
            ("app/tests/plain.rs", PLAIN),
        ] {
            write(file, text);
        }
        sample
    }

    pub(super) fn new(dir: &TestDir, driver: &Path, builder: IndexBuilder, hidden: &'static [&'static str]) -> Self {
        let root = dir.0.canonicalize().unwrap();
        Self { hidden, ..Self::at(root.join(builder.to_string()), root.join("cas"), driver.to_path_buf(), builder) }
    }

    /// The one that is there.
    pub(super) fn at(ws: PathBuf, cas: PathBuf, driver: PathBuf, builder: IndexBuilder) -> Self {
        Self { ws, cas, driver, builder, hidden: &[], all_features: false }
    }

    pub(super) fn options(&self) -> IndexOptions {
        IndexOptions { builder: Some(self.builder), all_features: self.all_features, ..index_opts(&self.ws, &self.cas, &self.driver) }
    }

    /// Indexes the workspace with `edits` in it, and says whether that took the builder.
    pub(super) fn save(&self, edits: Edit) -> bool {
        for (file, text) in edits {
            write(&self.ws, file, text);
        }
        let before = self.checked();
        try_run_indexing(self.options()).expect("index");
        self.checked() != before
    }

    /// When the builder ran last. What it is to check is written anew each time.
    fn checked(&self) -> Option<(PathBuf, SystemTime)> {
        let file = self.variant()?.join("target_kinds.json");
        let time = fs::metadata(&file).ok()?.modified().ok()?;
        Some((file, time))
    }

    /// The index published last.
    pub(super) fn variant(&self) -> Option<PathBuf> {
        let base = self.ws.join("target/ridx");
        published_variant(&base).map(|(variant, _)| base.join(variant))
    }

    /// The records of the units in the index, by the target: its name, kind, file and features.
    pub(super) fn units(&self) -> BTreeMap<String, Vec<Value>> {
        let mut units: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for path in fs::read_dir(self.variant().unwrap().join(".deps")).unwrap().flatten().map(|entry| entry.path()) {
            let record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            // A unit has up to three records, one of them named after its shard.
            if record["is_dependency"] == true || Path::new(record["object_path"].as_str().unwrap()).file_stem() != path.file_stem() {
                continue;
            }
            let root = record["compiler_args"].as_array().unwrap().iter().find(|arg| arg.as_str().is_some_and(|arg| arg.ends_with(".rs") && !arg.starts_with('-')));
            let target = format!("{} {} {} {}", record["name"], record["target_kind"], root.unwrap(), record["enabled_features"]);
            units.entry(target.replace('"', "")).or_default().push(record);
        }
        units
    }

    /// The libraries beside the index, each with its features.
    pub(super) fn beside(&self) -> Vec<String> {
        let records = fs::read_dir(self.variant().unwrap().join(".extra/.deps")).unwrap().map(|entry| fs::read(entry.unwrap().path()).unwrap());
        let records = records.map(|text| serde_json::from_slice::<Value>(&text).unwrap());
        let mut beside: Vec<String> = records.map(|record| format!("{} {}", record["name"], record["enabled_features"]).replace('"', "")).collect();
        beside.sort();
        beside
    }

    /// Each target has one unit in the index, of the text as it is and without errors, and each function and struct is used
    /// where its name stands and nowhere else.
    pub(super) fn check(&self, case: &str) {
        let case = format!("with {}, {case}", self.builder);
        for (target, records) in self.units() {
            assert_eq!(records.len(), 1, "{case}: the units of {target}");
            let is_whole = records[0]["kept_from"].is_null() && !records[0]["generation"].as_str().unwrap().ends_with("-errors");
            assert!(is_whole, "{case}: {target} keeps an index of before, or has errors");
        }
        let index = WorkspaceIndex::open(self.variant().unwrap()).unwrap();
        let path = |file: &str| self.ws.join(file).display().to_string();
        let texts = self.texts();
        for (name, at) in items(&texts) {
            let mut uses = places(&texts, &name);
            uses.retain(|place| *place != at);
            assert_eq!(self.uses(&index, &at), uses, "{case}: the uses of `{name}`");
            for (file, line, column) in &uses {
                let found = index.find_definition_at(&path(file), *line, *column).map(|found| (found.file.replace('\\', "/"), found.start_line, found.start_col));
                assert_eq!(found.as_ref(), Some(&at), "{case}: where `{name}` in {file}:{line} leads");
            }
        }
    }

    /// Each unit names the libraries of the workspace that the index has, also one that was compiled against another build of
    /// them, or before them.
    pub(super) fn check_links(&self, case: &str) {
        let units = self.units();
        let text = |record: &Value, field: &str| record[field].as_str().unwrap_or_default().to_string();
        let libraries: Vec<(String, String)> =
            units.values().flatten().filter(|record| record["target_kind"] == "lib").map(|record| (text(record, "name"), text(record, "unit_key"))).collect();
        for (target, records) in &units {
            for (name, _) in &libraries {
                let named = text(&records[0]["extern_units"], name);
                let is_there = named.is_empty() || libraries.contains(&(name.clone(), named));
                assert!(is_there, "with {}, {case}: {target} names a `{name}` that is not in the index", self.builder);
            }
        }
    }

    /// Where the index says that `name` is used. For a workspace that does not compile as a whole.
    pub(super) fn uses_of(&self, name: &str) -> Vec<String> {
        let index = WorkspaceIndex::open(self.variant().unwrap()).unwrap();
        let (_, at) = items(&self.texts()).into_iter().find(|(item, _)| item == name).unwrap();
        self.uses(&index, &at).into_iter().map(|(file, line, _)| format!("{file}:{line}")).collect()
    }

    fn uses(&self, index: &WorkspaceIndex, (file, line, column): &Place) -> Vec<Place> {
        let found = index.find_references_at(&self.ws.join(file).display().to_string(), *line, *column).map(|found| found.references).unwrap_or_default();
        let mut uses: Vec<Place> = found.iter().map(|used| (used.file.replace('\\', "/"), used.span.start_line(), used.span.start_col())).collect();
        uses.sort();
        uses
    }

    /// The texts of the workspace that the index has.
    fn texts(&self) -> Vec<(String, String)> {
        let (mut texts, mut dirs) = (Vec::new(), vec![self.ws.clone()]);
        while let Some(dir) = dirs.pop() {
            for path in fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path()) {
                let file = path.strip_prefix(&self.ws).unwrap().display().to_string().replace('\\', "/");
                if path.is_dir() && file != "target" {
                    dirs.push(path);
                } else if file.ends_with(".rs") && !self.hidden.contains(&file.as_str()) {
                    texts.push((file, fs::read_to_string(path).unwrap()));
                }
            }
        }
        texts
    }
}

/// The functions and structs in `texts` that other code can name, each with the place of its name.
fn items(texts: &[(String, String)]) -> Vec<(String, Place)> {
    let of = |(file, text): &(String, String)| {
        let named = |(row, line): (usize, &str)| {
            let at = ["pub fn ", "pub struct "].iter().find_map(|keyword| Some(line.find(keyword)? + keyword.len()))?;
            let name = line[at..].split(['(', ';']).next()?;
            Some((name.to_string(), (file.clone(), row as u32 + 1, at as u32 + 1)))
        };
        text.lines().enumerate().filter_map(named).collect::<Vec<_>>()
    };
    texts.iter().flat_map(of).collect()
}

/// Each place where `name` stands in `texts`.
fn places(texts: &[(String, String)], name: &str) -> Vec<Place> {
    let is_part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut places = Vec::new();
    for (file, text) in texts {
        for (row, line) in text.lines().enumerate() {
            let found = line.match_indices(name).filter(|(at, _)| !is_part(line[..*at].chars().next_back()) && !is_part(line[at + name.len()..].chars().next()));
            places.extend(found.map(|(at, _)| (file.clone(), row as u32 + 1, at as u32 + 1)));
        }
    }
    places.sort();
    places
}
