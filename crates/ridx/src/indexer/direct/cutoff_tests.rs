/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::after_cargo;
use super::super::graph::build_workspace_dependency_graphs;
use super::super::units::{hash_matches, read_all, source_hashes};
use super::*;
use ridx_format::{DefKind, IndexReader, IndexWriter, RawReference};
use std::fs;
use std::time::SystemTime;

/// A workspace of three units, with those each uses.
const UNITS: [(&str, &[&str]); 3] = [("a", &[]), ("b", &["a"]), ("c", &["a", "b"])];
const A: &str = "pub fn f() -> u32 {\n    1\n}\n";
pub(super) const B: &str = "pub fn g() -> u32 {\n    a::f()\n}\n";
pub(super) const C: &str = "pub fn h() -> u32 {\n    b::g()\n}\n";
/// `B` with an error in the body.
pub(super) const B_WITH_ERROR: &str = "pub fn g() -> u32 {\n    a::missing()\n}\n";
const VARIANT: &str = "dev-1";

/// Indexed by the builder, which recorded nothing for the fast path. The shard of `b` references `a::f`.
pub(super) struct Ws {
    pub(super) root: PathBuf,
    /// How the compile of a unit ends, when it does not succeed.
    pub(super) ends: HashMap<&'static str, UnitOutcome>,
    /// The library beside the index, if one is.
    beside: Option<&'static str>,
}

impl Ws {
    pub(super) fn new(dir: &Path) -> Self {
        let ws = Self { root: dir.canonicalize().unwrap(), ends: HashMap::new(), beside: None };
        for deps in [".deps", ".extra/.deps"] {
            fs::create_dir_all(ws.variant().join(deps)).unwrap();
        }
        for ((unit, _), text) in UNITS.into_iter().zip([A, B, C]) {
            fs::create_dir_all(ws.root.join(unit)).unwrap();
            ws.edit(unit, text);
            ws.compiled(unit, "/builder/deps", UnitOutcome::Built);
            ws.shard(unit, None);
        }
        ws.shard("b", Some(("a/lib.rs", 1, 8)));
        ws
    }

    pub(super) fn variant(&self) -> PathBuf {
        self.root.join(VARIANT)
    }

    /// Has the library `unit` out of the index, with only its record.
    pub(super) fn put_beside(&mut self, unit: &'static str) {
        fs::remove_file(self.sidecar(unit)).unwrap();
        fs::remove_file(self.variant().join(format!("{unit}.ridx"))).unwrap();
        self.beside = Some(unit);
    }

    /// The shard of `unit`, with one reference to `a::f` at a place in a file.
    fn shard(&self, unit: &str, target: Option<(&str, u32, u32)>) {
        let mut shard = IndexWriter::new(unit, "0.1.0");
        if let Some((file, target_line, target_col)) = target {
            shard.add_reference(RawReference {
                file: format!("{unit}/lib.rs"),
                start_line: 2,
                start_col: 8,
                end_line: 2,
                end_col: 9,
                target_def_id: None,
                target_path: "a::f".into(),
                target_file: Some(file.into()),
                target_unit: None,
                target_line,
                target_col,
                kind: DefKind::Fn,
                is_write: false,
                is_macro_expansion: false,
            });
        }
        shard.write_to(&mut fs::File::create(self.root.join(VARIANT).join(format!("{unit}.ridx"))).unwrap()).unwrap();
    }

    pub(super) fn edit(&self, unit: &str, text: &str) {
        fs::write(self.root.join(unit).join("lib.rs"), text).unwrap();
    }

    fn sidecar(&self, unit: &str) -> PathBuf {
        self.variant().join(if self.beside == Some(unit) { ".extra/.deps" } else { ".deps" }).join(format!("{unit}.json"))
    }

    /// What the driver leaves of `unit`, whose metadata goes to `out_dir`: its sidecar, with the hashes of the text it read.
    fn compiled(&self, unit: &str, out_dir: &str, outcome: UnitOutcome) {
        let file = format!("{unit}/lib.rs");
        let path = self.root.join(&file).canonicalize().unwrap();
        let mut args = vec!["rustc".to_string(), "--out-dir".into(), out_dir.into()];
        for dep in UNITS.into_iter().filter(|u| u.0 == unit).flat_map(|u| u.1) {
            args.extend(["--extern".to_string(), format!("{dep}=/builder/deps/lib{dep}.rmeta")]);
        }
        let mut record = serde_json::json!({
            "name": unit,
            "compiler_args": args,
            "own_sources": [path],
            "file_hashes": { file: ridx_format::normalized_source_hash(&fs::read(&path).unwrap()) },
            "object_path": self.root.join(VARIANT).join(format!("{unit}.ridx")),
            "generation": if outcome == UnitOutcome::Built { "1" } else { "1-errors" },
        });
        if self.beside == Some(unit) {
            record.as_object_mut().unwrap().remove("object_path");
        }
        fs::write(self.sidecar(unit), record.to_string()).unwrap();
    }

    /// Marks `unit` as one that keeps the index of `variant`.
    pub(super) fn keep(&self, unit: &str, variant: &str) {
        let mut record: serde_json::Value = serde_json::from_slice(&fs::read(self.sidecar(unit)).unwrap()).unwrap();
        record["kept_from"] = variant.into();
        fs::write(self.sidecar(unit), record.to_string()).unwrap();
    }

    /// What a run of the builder records, which compiled `units`; the others are behind one of them that has errors.
    pub(super) fn builder(&self, units: &[&'static str]) {
        let since = SystemTime::now();
        // Past the resolution of file times.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let how = |unit: &str| self.ends.get(unit).copied().unwrap_or(UnitOutcome::Built);
        for unit in units.iter().filter(|unit| how(unit) != UnitOutcome::LeftOut) {
            self.compiled(unit, "/builder/deps", how(unit));
        }
        after_cargo::record(&self.root.join(VARIANT), &self.root, since, self.ends.is_empty(), &after_cargo::Told::default());
    }

    /// One run after the edits made since the last: the units it compiled, in order, each with the libraries it took from
    /// the directory of this path, and how the turn of each affected unit ended.
    pub(super) fn run(&self) -> (Vec<String>, HashMap<String, UnitOutcome>) {
        let (_, read, aliases) = read_all(&self.root.join(VARIANT), &self.root).unwrap();
        let (dependencies_of, _) = build_workspace_dependency_graphs(&read);
        let units: HashMap<String, UnitEntry> = read.into_iter().map(|(t, n, a, e, f, p)| (t, (n, a, e, f, p))).collect();
        let is_on_disk = |own: &HashMap<String, u64>| own.iter().all(|(file, &hash)| hash_matches(source_hashes(&fs::read(self.root.join(file)).unwrap()), hash));
        let changed: HashSet<String> = units.iter().filter(|(_, unit)| !is_on_disk(&unit.3)).map(|(unit, _)| unit.clone()).collect();
        let upstream = upstream_of(&units, &dependencies_of);
        let affected = UNITS.iter().map(|unit| unit.0).filter(|unit| changed.contains(*unit) || upstream[*unit].iter().any(|dep| changed.contains(dep)));
        let direct_dir = self.root.join("target/ridx-direct");
        let log = Mutex::new(Vec::new());
        let compile = |unit: &str, here: &HashSet<String>| {
            let mut here: Vec<&str> = here.iter().map(String::as_str).collect();
            here.sort();
            log.lock().unwrap().push([&[unit], here.as_slice()].concat().join(" "));
            let outcome = self.ends.get(unit).copied().unwrap_or(UnitOutcome::Built);
            if outcome != UnitOutcome::LeftOut {
                self.compiled(unit, direct_dir.join("deps").to_str().unwrap(), outcome);
            }
            outcome
        };
        let records = Records::new(&direct_dir);
        let run =
            Run { units: &units, aliases: &aliases, changed: &changed, dependencies_of: &dependencies_of, records, work_dir: &self.root, variant: VARIANT, not_built_here: &[] };
        let cutoff = Cutoff::new(run);
        let outcomes = affected.map(|unit| (unit.to_string(), cutoff.visit(unit, &compile))).collect();
        cutoff.join();
        cutoff.finish();
        (log.into_inner().unwrap(), outcomes)
    }

    /// The units compiled by the run after `unit` got the text `text`.
    pub(super) fn saved(&self, unit: &str, text: &str) -> Vec<String> {
        self.edit(unit, text);
        self.run().0
    }

    /// Where the reference of `b` leads.
    fn b_target(&self) -> (u32, u32) {
        let reader = IndexReader::open(self.root.join(VARIANT).join("b.ridx")).unwrap();
        let r = reader.references()[0];
        (r.target_line(), r.target_col())
    }

    fn unread(&self) -> Vec<String> {
        Records::new(&self.root.join("target/ridx-direct")).unread().into_iter().collect()
    }
}

#[test]
fn test_dependents_of_an_edit_that_keeps_the_interface_are_not_compiled() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Ws::new(dir.path());
    // Without a view what depends on the edit is compiled, and recorded.
    assert_eq!(ws.saved("a", "pub fn f() -> u32 {\n    2\n}\n"), ["a", "b liba", "c liba libb"]);

    // A body and a line above `f`: `b` and `c` are left, `b`'s reference follows `f` to its new line.
    ws.edit("a", "// moved\npub fn f() -> u32 {\n    let one = 1;\n    one\n}\n");
    let (compiled, outcomes) = ws.run();
    assert_eq!(compiled, ["a liba libb libc"]);
    assert_eq!(outcomes["b"], UnitOutcome::Skipped);
    assert_eq!(outcomes["c"], UnitOutcome::Skipped);
    assert_eq!(ws.b_target(), (2, 8), "the reference moved with the definition");

    // An edit of `c` compiles it against `b` built anew: `b`'s metadata names the `a` before.
    assert_eq!(ws.saved("c", "pub fn h() -> u32 {\n    b::g() + 1\n}\n"), ["b liba libb libc", "c liba libb libc"], "the dependency whose metadata is older first");

    // A changed signature reaches the dependents.
    let compiled = ws.saved("a", "// moved\npub fn f() -> u64 {\n    1\n}\n");
    assert_eq!(compiled.len(), 3, "{compiled:?}");
}

/// Review of 2a030462: a target file named as no file on disk (`--remap-path-prefix`) was taken for one not moved.
#[test]
fn test_a_target_file_no_path_resolves_compiles_the_dependent() {
    // Each case alone (review of 6b27649c): `lib.rs` may be `a`'s moved file; `option.rs` is no file of `a`.
    for (file, line, expected) in [("/virtual-source/lib.rs", 1, vec!["a", "b liba"]), ("/rustc/0000/library/core/src/option.rs", 572, vec!["a"])] {
        let dir = tempfile::tempdir().unwrap();
        let ws = Ws::new(dir.path());
        ws.shard("b", Some((file, line, 8)));
        ws.builder(&["a", "b", "c"]);
        assert_eq!(ws.saved("a", "\npub fn f() -> u32 {\n    1\n}\n"), expected, "{file}");
    }
}

#[test]
fn test_a_reference_that_cannot_be_placed_compiles_the_dependent() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Ws::new(dir.path());
    // `b`'s reference names a position no interface token of `a` starts at. Its view is recorded after (review of
    // 2a030462: recorded before, the shard written since made it no view, and `b` was compiled for that).
    ws.shard("b", Some(("a/lib.rs", 2, 5)));
    ws.builder(&["a", "b", "c"]);
    ws.edit("a", "\npub fn f() -> u32 {\n    1\n}\n");
    let (compiled, outcomes) = ws.run();
    assert_eq!(compiled, ["a", "b liba"], "`b` compiled");
    assert_eq!(outcomes["c"], UnitOutcome::Skipped, "`c` sees the same interfaces: left, its metadata now older than `b`'s");
    assert_eq!(ws.saved("c", "pub fn h() -> u32 {\n    b::g() + 2\n}\n"), ["c liba libb"], "`b` is no older than its dependency: `c` alone");
}

/// The library of a crate with errors was taken for one compiled here, and each save of a crate that depends on it went to
/// Cargo, which stopped on the same errors.
#[test]
fn test_a_crate_with_errors_has_its_last_library() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Ws::new(dir.path());
    ws.builder(&["a", "b", "c"]);
    ws.ends.insert("b", UnitOutcome::BuiltWithErrors);
    ws.edit("b", B_WITH_ERROR);
    let (compiled, outcomes) = ws.run();
    assert_eq!((compiled.as_slice(), outcomes["c"]), (["b".to_string()].as_slice(), UnitOutcome::Skipped));
    assert_eq!(ws.saved("c", "// Edited.\npub fn h() -> u32 {\n    b::g()\n}\n"), ["c"], "against the library the builder made");

    // Mended, it has the interface it had, and `c` is compiled when it is edited.
    ws.ends.clear();
    assert_eq!(ws.saved("b", "pub fn g() -> u32 {\n    a::f() + 1\n}\n"), ["b libc"]);
    assert_eq!(ws.saved("c", C), ["c libb libc"]);

    // A text with an error older than what `a` is now has a library no crate is compiled against.
    ws.saved("a", "pub fn f() -> u32 {\n    2\n}\n");
    ws.ends.insert("b", UnitOutcome::BuiltWithErrors);
    assert_eq!(ws.saved("b", B_WITH_ERROR), ["b liba libb libc"]);
    ws.edit("c", "// Edited.\npub fn h() -> u32 {\n    b::g()\n}\n");
    let (compiled, outcomes) = ws.run();
    assert_eq!((compiled.len(), outcomes["c"]), (0, UnitOutcome::LeftOut), "{compiled:?}");
    ws.ends.clear();
    assert_eq!(ws.saved("b", B), ["b liba libb libc", "c liba libb libc"]);
}

/// The interface of the text with the error was recorded for the library, though its users had the one before: a function
/// added with it had no uses after the error was mended.
#[test]
fn test_what_was_added_with_an_error_reaches_its_users_when_it_is_mended() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Ws::new(dir.path());
    ws.builder(&["a", "b", "c"]);
    ws.ends = HashMap::from([("b", UnitOutcome::BuiltWithErrors), ("c", UnitOutcome::BuiltWithErrors)]);
    let added = "pub fn added() {}\n";
    assert_eq!(ws.saved("b", &format!("{B_WITH_ERROR}{added}")), ["b"]);
    assert_eq!(ws.saved("c", "pub fn h() -> u32 {\n    b::added();\n    b::g()\n}\n"), ["c"]);
    ws.ends.clear();
    assert_eq!(ws.saved("b", &format!("{B}{added}")), ["b", "c libb"]);
}

/// The builder ran while `b` had an error and left `c` out: each save of `c` went to the builder, which left it out again.
#[test]
fn test_a_crate_behind_one_the_builder_found_with_errors_keeps_its_index() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Ws::new(dir.path());
    ws.builder(&["a", "b", "c"]);
    ws.ends.insert("b", UnitOutcome::BuiltWithErrors);
    ws.edit("b", B_WITH_ERROR);
    ws.builder(&["a", "b"]);
    assert!(ws.unread().is_empty());
    ws.edit("a", "// moved\npub fn f() -> u32 {\n    1\n}\n");
    let (compiled, outcomes) = ws.run();
    assert_eq!(compiled, ["a"]);
    assert_eq!((outcomes["b"], outcomes["c"], ws.b_target()), (UnitOutcome::Skipped, UnitOutcome::Skipped, (2, 8)));
    ws.edit("c", "// Edited.\npub fn h() -> u32 {\n    b::g()\n}\n");
    let (compiled, outcomes) = ws.run();
    assert_eq!((compiled.len(), outcomes["c"]), (0, UnitOutcome::LeftOut), "{compiled:?}");
    ws.edit("a", "pub fn f() -> u64 {\n    1\n}\n");
    let (compiled, outcomes) = ws.run();
    assert_eq!((compiled, outcomes["c"]), (vec!["a liba".to_string(), "b liba".to_string()], UnitOutcome::LeftOut));
    ws.ends.clear();
    assert_eq!(ws.saved("b", B), ["b liba", "c liba libb"]);
}

/// The compiler does not get past an open bracket: it leaves nothing, and each save went to Cargo, which stops there too.
#[test]
fn test_a_text_that_cannot_be_read_leaves_the_last_index() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Ws::new(dir.path());
    ws.builder(&["a", "b", "c"]);
    ws.ends.insert("b", UnitOutcome::LeftOut);
    let open = format!("{B}pub fn open( {{\n");
    ws.edit("b", &open);
    let (compiled, outcomes) = ws.run();
    assert_eq!((compiled, outcomes["b"], outcomes["c"]), (vec!["b".to_string()], UnitOutcome::LeftOut, UnitOutcome::Skipped));
    assert_eq!(ws.unread(), ["b"]);
    assert_eq!(ws.saved("c", "// Edited.\npub fn h() -> u32 {\n    b::g()\n}\n"), ["b", "c"], "tried again, and `c` against its last library");

    // The builder compiles `a` meanwhile: the library of `b` is of the one before.
    ws.edit("a", "pub fn f() -> u64 {\n    1\n}\n");
    ws.builder(&["a", "b"]);
    assert_eq!(ws.unread(), ["b"]);
    ws.edit("c", C);
    let (compiled, outcomes) = ws.run();
    assert_eq!((compiled, outcomes["b"], outcomes["c"]), (vec!["b libc".to_string()], UnitOutcome::LeftOut, UnitOutcome::LeftOut));
    ws.ends.clear();
    assert_eq!(ws.saved("b", B), ["b libc", "c libb libc"], "taken back it is no change, and is compiled against `a` before `c`");
    assert!(ws.unread().is_empty());
}

/// A target that needs features left off keeps its index while the check with them fails: each save that changed the
/// interface of its library went to Cargo.
#[test]
fn test_a_kept_crate_goes_to_the_builder_only_when_that_may_compile_it() {
    let changes_a = |ws: &Ws| ws.edit("a", "pub fn f() -> u64 {\n    1\n}\n");
    let c_after = |kept_from: &str, edit: &dyn Fn(&Ws), b: Option<UnitOutcome>| {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Ws::new(dir.path());
        ws.builder(&["a", "b", "c"]);
        ws.keep("c", kept_from);
        ws.ends.extend(b.map(|outcome| ("b", outcome)));
        edit(&ws);
        let (compiled, outcomes) = ws.run();
        assert!(!compiled.iter().any(|unit| unit.starts_with('c')), "never by the arguments of another configuration: {compiled:?}");
        outcomes["c"]
    };
    assert_eq!(c_after(VARIANT, &changes_a, None), UnitOutcome::LeftOut, "the builder left it out with this text");
    assert_eq!(c_after(VARIANT, &|ws| ws.edit("c", "// Edited.\n"), None), UnitOutcome::Failed, "with another text it may compile");
    assert_eq!(c_after("dev-0", &changes_a, None), UnitOutcome::Failed, "nothing is known of it here");
    assert_eq!(c_after("dev-0", &changes_a, Some(UnitOutcome::BuiltWithErrors)), UnitOutcome::LeftOut, "the builder would not get to it");
}

/// What a run compiled before it was stopped has no view, and what it wrote may be half: it is compiled again before the
/// units that depend on it. What the builder compiled is taken from where the builder puts it.
#[test]
fn test_a_library_is_taken_from_where_its_last_whole_compile_put_it() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Ws::new(dir.path());
    ws.builder(&["a", "b", "c"]);
    ws.compiled("b", dir.path().canonicalize().unwrap().join("target/ridx-direct/deps").to_str().unwrap(), UnitOutcome::Built);
    let edited = |n: u32| format!("pub fn h() -> u32 {{\n    b::g() + {n}\n}}\n");
    assert_eq!(ws.saved("c", &edited(1)), ["b", "c libb"]);
    assert_eq!(ws.saved("c", &edited(2)), ["c libb libc"]);
    ws.builder(&["a", "b", "c"]);
    assert_eq!(ws.saved("c", &edited(3)), ["c"]);
}
