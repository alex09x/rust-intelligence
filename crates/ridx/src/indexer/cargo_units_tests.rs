/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::indexer::last_good::{settle_after_check, Checked};
use crate::indexer::required_features::{SkippedTarget, SkippedTargets};
use crate::indexer::seeding::start_without_graph;

/// The hash in the name of a unit in the configuration `n`.
fn hash(n: u32) -> String {
    format!("{:016x}", 0xabcd_ef00_0000_0000_u64 + u64::from(n))
}

/// That in the name of the library `krate` in the configuration `n`.
fn hash_of_crate(krate: &str, n: u32) -> String {
    hash(n + 256 * krate.bytes().map(u32::from).sum::<u32>())
}

/// The line of Cargo for the target `name` of the package `package`, compiled into `file`.
fn line(kind: &str, name: &str, is_test: bool, package: &str, file: &str, is_fresh: bool) -> String {
    let message = json!({
        "reason": "compiler-artifact",
        "package_id": format!("path+file:///w/{package}#0.1.0"),
        "manifest_path": format!("/w/{package}/Cargo.toml"),
        "target": { "kind": [kind], "crate_types": [if kind == "proc-macro" || kind == "lib" { kind } else { "bin" }], "name": name, "src_path": format!("/w/{package}/{kind}.rs") },
        "profile": { "opt_level": "0", "test": is_test },
        "features": ["default"],
        "filenames": [file],
        "executable": null,
        "fresh": is_fresh,
    });
    format!("{message}\n")
}

/// The units of a check that says `lines`.
fn units(lines: &[String]) -> Units {
    let end = "{\"reason\":\"build-script-executed\"}\nnot of Cargo\n{\"reason\":\"build-finished\",\"success\":false}\n";
    Units::read(format!("{}{end}", lines.concat()).as_bytes()).unwrap()
}

/// What the driver records of a unit that is compiled into `file`.
fn record(kind: &str, name: &str, package: &str, file: &str) -> Value {
    let file = Path::new(file);
    let krate = name.replace('-', "_");
    let mut args =
        vec!["rustc".to_string(), "--crate-name".into(), krate.clone(), format!("{package}/{kind}.rs"), "--out-dir".into(), file.parent().unwrap().display().to_string()];
    // The hash is in the name of the file, which rustc has as an option.
    if let Some((_, hash)) = file.file_stem().and_then(|stem| stem.to_str()?.rsplit_once('-')).filter(|(_, hash)| hash.len() == 16) {
        args.extend(["-C".into(), format!("extra-filename=-{hash}")]);
    }
    json!({ "name": krate, "target_kind": kind, "source_root": format!("/w/{package}"), "enabled_features": ["default"], "compiler_args": args })
}

#[test]
fn test_cargo_and_the_driver_name_the_same_unit() {
    // The kind of the target, whether it is its tests, its kind in the record, its name, the package, and the files: of
    // Cargo 1.100 and before.
    let targets = [
        ("lib", false, "lib", "mid", "mid", "build/mid/#/out/libmid-#.rmeta", "deps/libmid-#.rmeta"),
        ("lib", true, "test", "mid", "mid", "build/mid/#/out/libmid-#.rmeta", "deps/libmid-#.rmeta"),
        ("bin", false, "bin", "my-app", "app", "build/my-app/#/out/libmy_app-#.rmeta", "deps/libmy_app-#.rmeta"),
        ("bin", true, "test", "my-app", "app", "build/my-app/#/out/libmy_app-#.rmeta", "deps/libmy_app-#.rmeta"),
        ("test", true, "test", "it", "app", "build/my-app/#/out/libit-#.rmeta", "deps/libit-#.rmeta"),
        ("example", false, "example", "ex", "app", "build/my-app/#/out/libex-#.rmeta", "examples/libex-#.rmeta"),
        ("proc-macro", false, "lib", "p_m", "pm", "build/p-m/#/out/libp_m-#.dylib", "deps/p_m-#.dll"),
    ];
    for (n, (kind, is_test, recorded, name, package, now, before)) in (1..).zip(targets) {
        for file in [now, before] {
            let file = |n: u32| format!("/t/debug/{}", file.replace('#', &hash(n)));
            let units = units(&[line(kind, name, is_test, package, &file(n), false)]);
            let is_one = |n: u32| units.have(&record(recorded, name, package, &file(n)));
            assert_eq!((is_one(n), is_one(n + 100)), (true, false), "{kind} {name} in {}", file(n));
            let mut of_mitts = record(recorded, name, package, &file(n));
            of_mitts["run"] = "1".into();
            assert!(!units.have(&of_mitts));
        }
    }
}

/// The file of a build script says nothing of its unit, and the fast path compiles it into another directory.
#[test]
fn test_a_build_script_is_told_by_its_directory() {
    for (file, args) in [("build/my-app/#/out/build_script_build", vec![]), ("build/my-app-#/build-script-build", vec!["-C".to_string(), "extra-filename=-#".into()])] {
        let file = format!("/t/debug/{file}").replace('#', &hash(1));
        let units = units(&[line("custom-build", "build-script-build", false, "app", &file, true)]);
        let of = |package: &str, dir: &Path, args: &[String]| {
            let mut record = record("custom-build", "build-script-build", package, &dir.join("build_script_build").display().to_string());
            record["compiler_args"].as_array_mut().unwrap().extend(args.iter().map(|arg| arg.replace('#', &hash(1)).into()));
            units.have(&record)
        };
        let dir = Path::new(&file).parent().unwrap();
        assert!(of("app", dir, &args), "{file}");
        assert!(!of("app", Path::new(&file.replace(&hash(1), &hash(2))).parent().unwrap(), &[]), "of another configuration");
        let direct = Path::new("/w/target/ridx-direct/deps");
        assert!(of("app", direct, &[]) && !of("other", direct, &[]));
    }
}

#[test]
fn test_a_check_that_compiled_nothing_names_no_units() {
    let whole = line("lib", "mid", false, "mid", &format!("/t/debug/deps/libmid-{}.rmeta", hash(1)), true);
    assert!(Units::read(b"").is_none(), "a manifest that cannot be read");
    assert!(Units::read(whole.as_bytes()).is_none(), "one that was stopped");
    assert_eq!(units(&[whole]).found_compiled().count(), 1);
}

/// A variant with records, and a target directory.
struct Index {
    dir: tempfile::TempDir,
}

impl Index {
    fn new() -> Self {
        let index = Self { dir: tempfile::tempdir().unwrap() };
        for dir in ["dev-2/.deps", "dev-2/.stale/.deps", "debug"] {
            fs::create_dir_all(index.dir.path().join(dir)).unwrap();
        }
        index
    }

    fn variant(&self) -> PathBuf {
        self.dir.path().join("dev-2")
    }

    fn library(&self, krate: &str, n: u32) -> String {
        self.dir.path().join("debug/deps").join(format!("lib{krate}-{}.rmeta", hash_of_crate(krate, n))).display().to_string()
    }

    /// Adds the unit of the library `krate` from the configuration `n`, with `fields` in its record.
    fn add(&self, deps: &str, krate: &str, n: u32, fields: &[(&str, Value)]) -> PathBuf {
        let name = format!("{krate}-{}", hash_of_crate(krate, n));
        let shard = self.variant().join(format!("{name}.ridx"));
        fs::write(&shard, krate).unwrap();
        let mut record = record("lib", krate, krate, &self.library(krate, n));
        record["object_path"] = shard.display().to_string().into();
        record["is_dependency"] = false.into();
        for (field, value) in fields {
            record[*field] = value.clone();
        }
        let path = self.variant().join(deps).join(format!("{name}.json"));
        fs::write(&path, record.to_string()).unwrap();
        path
    }

    /// What Cargo says of that unit.
    fn line(&self, krate: &str, n: u32, is_fresh: bool) -> String {
        line("lib", krate, false, krate, &self.library(krate, n), is_fresh)
    }

    /// The libraries of the index as their records name them: the crate, the configuration, and the variant one is kept from.
    fn libraries(&self) -> Vec<String> {
        let shards = fs::read_dir(self.variant()).unwrap().flatten().filter(|entry| entry.path().extension().is_some_and(|extension| extension == "ridx")).count();
        let records = sidecars(&self.variant().join(".deps"), SystemTime::UNIX_EPOCH);
        assert_eq!(records.len(), shards, "a shard for each record");
        let said = |(path, record, _): &(PathBuf, Value, bool)| {
            let (krate, hash) = path.file_stem().unwrap().to_str().unwrap().rsplit_once('-').unwrap();
            let kept = record["kept_from"].as_str().map(|from| format!(" kept from {from}")).unwrap_or_default();
            format!("{krate} {}{kept}", u64::from_str_radix(hash, 16).unwrap() & 0xff)
        };
        records.iter().map(said).collect()
    }
}

/// The variant that a branch had went, and Cargo still has its units: the index had the crates as another variant has them.
#[test]
fn test_units_compiled_for_a_variant_that_is_gone_are_compiled_again() {
    let index = Index::new();
    index.add(".deps", "low", 1, &[]);
    index.add(".deps", "mid", 2, &[]);
    index.add(".stale/.deps", "app", 2, &[]);
    index.add(".deps", "kept", 1, &[("kept_from", "dev-1".into())]);
    index.add(".deps", "either", 2, &[]);
    let found: Vec<String> = ["low", "mid", "app", "kept", "either", "new"].iter().map(|krate| index.line(krate, 1, true)).collect();
    let script = |krate: &str| {
        let file = format!("/t/debug/build/{krate}-{}/build-script-build", hash_of_crate(krate, 7));
        line("custom-build", "build-script-build", false, krate, &file, true)
    };
    let units = units(&[found.concat(), script("either"), script("mid"), index.line("built", 1, false)]);
    let members = ["low", "mid", "app", "kept", "built", "new"].map(|name| (name.to_string(), Path::new("/w").join(name))).into();
    let lost = |all: bool, dependencies: bool| {
        let mut lost = units.lost_in(&index.variant(), &members, all, dependencies);
        lost.sort();
        lost
    };
    let hashes = |units: &[(&str, u32)]| {
        let mut hashes: Vec<String> = units.iter().map(|(krate, n)| hash_of_crate(krate, *n)).collect();
        hashes.sort();
        hashes
    };
    assert_eq!(lost(false, true), hashes(&[("mid", 1), ("app", 1), ("kept", 1)]));
    // Nothing says what changed, and of these the index has no record. The build script of a dependency never has one.
    assert_eq!(lost(true, true), hashes(&[("mid", 1), ("app", 1), ("kept", 1), ("either", 1), ("new", 1), ("mid", 7)]));
    assert_eq!(lost(true, false), hashes(&[("mid", 1), ("app", 1), ("kept", 1), ("new", 1), ("mid", 7)]));
}

/// `cargo metadata` can fail where the check does not. Then all is compiled for a variant that has nothing, or has it from
/// Mitts.
#[test]
fn test_what_a_check_starts_from_when_the_packages_are_not_known() {
    let index = Index::new();
    assert!(start_without_graph(&index.variant()), "a new variant");
    index.add(".deps", "low", 1, &[]);
    assert!(!start_without_graph(&index.variant()), "Cargo compiles what changed since");
    let of_mitts = index.add(".deps", "mid", 1, &[("run", "1-2".into())]);
    assert!(start_without_graph(&index.variant()));
    let stale = index.variant().join(STALE_DIR).join(".deps").join(of_mitts.file_name().unwrap());
    assert!(!of_mitts.exists() && stale.is_file(), "it stands in for a crate that fails");
    assert_eq!(sidecars(&index.variant().join(".deps"), SystemTime::UNIX_EPOCH).len(), 1);
}

#[test]
fn test_a_unit_is_forgotten_by_its_fingerprint() {
    let index = Index::new();
    let debug = index.dir.path().join("debug");
    let fingerprints = |n: u32| [format!(".fingerprint/my-app-{}", hash(n)), format!("build/my-app/{}/fingerprint", hash(n))].map(|dir| debug.join(dir));
    let files = ["deps/libmy_app-#.rmeta", "examples/libmy_app-#.rmeta", "build/my-app-#/build-script-build", "build/my-app/#/out/libmy_app-#.rmeta"];
    for (n, file) in (1..).zip(files) {
        for dir in [n, 9].into_iter().flat_map(fingerprints) {
            fs::create_dir_all(dir.join("inner")).unwrap();
        }
        let file = debug.join(file.replace('#', &hash(n)));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let units = units(&[line("lib", "my_app", false, "app", &file.display().to_string(), true)]);
        units.forget(&[hash(n), hash(8)]);
        let is_new_layout = file.ends_with(format!("out/libmy_app-{}.rmeta", hash(n)));
        assert!(!fingerprints(n)[usize::from(is_new_layout)].exists(), "{}", file.display());
        assert!(fingerprints(9).iter().all(|dir| dir.is_dir()), "that of another configuration");
    }
}

/// `cargo update` gives each crate above the updated one another name. The index took them over from the variant before, and
/// had both then: every save compiled both, one of them against libraries of before, with errors that were in no text.
#[test]
fn test_a_crate_is_in_the_index_once_whatever_cargo_names_it() {
    for ok in [true, false] {
        let index = Index::new();
        let from = index.dir.path().join("dev-1");
        // Of the variant before: `low` has the same name now, `mid` another one, and `far` is behind one with errors, or no
        // target now. Two crates of the registry, one of which only the variant before had.
        let mut taken: HashMap<PathBuf, PathBuf> = ["low", "mid", "far"].map(|krate| (index.add(".deps", krate, 1, &[]), from.clone())).into();
        taken.extend(["either", "gone"].map(|krate| (index.add(".deps", krate, 1, &[("is_dependency", true.into())]), from.clone())));
        std::thread::sleep(std::time::Duration::from_millis(30));
        let since = SystemTime::now();
        std::thread::sleep(std::time::Duration::from_millis(30));
        index.add(".deps", "mid", 2, &[]);
        let units = units(&[index.line("low", 1, true), index.line("either", 1, true), index.line("mid", 2, false)]);
        let checked = Checked { ok, since, units: Some(units), taken };
        let mut older = Vec::from_iter(settle_after_check(&index.variant(), &checked, &SkippedTargets::default(), &index.variant().join(STALE_DIR), None));
        older.sort();
        if ok {
            assert_eq!(index.libraries(), ["either 1", "low 1", "mid 2"]);
            assert!(older.is_empty(), "{older:?}");
        } else {
            assert_eq!(index.libraries(), ["either 1", "far 1 kept from dev-1", "gone 1", "low 1", "mid 2"]);
            assert_eq!(older, ["far", "gone"].map(|krate| format!("{krate}-{}", hash_of_crate(krate, 1))));
        }
    }
}

/// A target behind a feature is not one of the units of the check. Its own check comes next.
#[test]
fn test_a_target_that_cargo_leaves_out_stays() {
    let index = Index::new();
    let from = index.dir.path().join("dev-1");
    let is_test = [("target_kind", "test".into()), ("source_root", "/w/app".into())];
    let taken = HashMap::from([(index.add(".deps", "it", 1, &is_test), from)]);
    index.add(".stale/.deps", "slow", 1, &is_test);
    let target = |name: &str| SkippedTarget { root: "/w/app".into(), kind: "test".into(), name: name.into(), ..SkippedTarget::default() };
    let left_out = SkippedTargets { targets: vec![target("it"), target("slow")], ..SkippedTargets::default() };
    let checked = Checked { ok: true, since: SystemTime::now() + std::time::Duration::from_secs(9), units: Some(units(&[])), taken };
    settle_after_check(&index.variant(), &checked, &left_out, &index.variant().join(STALE_DIR), None);
    assert_eq!(index.libraries(), ["it 1 kept from dev-1", "slow 1 kept from dev-2"]);
}

/// A crate that did not compile kept the index of another configuration. After it was mended there Cargo finds it compiled.
#[test]
fn test_a_kept_unit_that_cargo_finds_compiled_is_kept_no_more() {
    for (text, kept) in [("fn f() {}\n", ""), ("fn g() {}\n", " kept from dev-1")] {
        let index = Index::new();
        let file = index.dir.path().join("lib.rs");
        fs::write(&file, text).unwrap();
        let (file, hash) = (file.display().to_string(), ridx_format::normalized_source_hash(b"fn f() {}\n"));
        index.add(".deps", "mid", 1, &[("kept_from", "dev-1".into()), ("own_sources", json!([file])), ("file_hashes", json!({ file: hash }))]);
        let checked = Checked { ok: true, since: SystemTime::now() + std::time::Duration::from_secs(9), units: Some(units(&[index.line("mid", 1, true)])), taken: HashMap::new() };
        settle_after_check(&index.variant(), &checked, &SkippedTargets::default(), &index.variant().join(STALE_DIR), None);
        assert_eq!(index.libraries(), [format!("mid 1{kept}")], "with {text}");
    }
}
