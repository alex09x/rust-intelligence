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
use serde_json::json;

/// The variants `dev-1` and `dev-2` of a workspace.
struct Ws {
    dir: tempfile::TempDir,
}

impl Ws {
    fn new() -> Self {
        let ws = Self { dir: tempfile::tempdir().unwrap() };
        for dir in [".deps", ".extra/.deps"].iter().flat_map(|deps| [ws.variant("dev-1").join(deps), ws.variant("dev-2").join(deps)]) {
            fs::create_dir_all(dir).unwrap();
        }
        ws
    }

    fn variant(&self, name: &str) -> PathBuf {
        self.dir.path().join("variants").join(name)
    }

    /// The source file of `krate`, with the text `text`.
    fn write(&self, krate: &str, text: &str) -> String {
        let file = self.dir.path().join(format!("{krate}.rs"));
        fs::write(&file, text).unwrap();
        file.display().to_string()
    }

    /// The record of the unit `name` (`mid-1`), compiled from what is on disk against the libraries `uses`.
    fn record(&self, name: &str, uses: &[&str]) -> Value {
        let (krate, hash) = name.split_once('-').unwrap();
        let file = self.dir.path().join(format!("{krate}.rs")).display().to_string();
        let text = fs::read(&file).unwrap_or_default();
        self.write(krate, std::str::from_utf8(&text).unwrap());
        let mut args = vec!["rustc".to_string(), "-C".into(), format!("extra-filename=-{hash}")];
        args.extend(uses.iter().flat_map(|used| ["--extern".to_string(), format!("{}=/deps/lib{used}.rmeta", used.split('-').next().unwrap())]));
        json!({ "name": krate, "target_kind": "lib", "is_dependency": false, "compiler_args": args, "own_sources": [file], "file_hashes": { file: ridx_format::normalized_source_hash(&text) } })
    }

    /// Records a unit in `deps` of the variant `variant`.
    fn add(&self, variant: &str, deps: &str, name: &str, uses: &[&str]) {
        fs::write(self.variant(variant).join(deps).join(format!("{name}.json")), serde_json::to_vec_pretty(&self.record(name, uses)).unwrap()).unwrap();
    }

    /// Those recorded beside `dev-2`, each with the libraries it uses.
    fn beside(&self) -> Vec<String> {
        let mut said: Vec<String> = recorded_in(&dir(&self.variant("dev-2")))
            .map(|(name, path)| {
                let record = read_record(&path).unwrap();
                assert!(record["object_path"].is_null(), "it is not in the index");
                let args = args_of(&record);
                let uses = externs(&args).iter().map(|(_, file)| format!(" {}", file.unwrap().file_stem().unwrap().to_string_lossy())).collect::<String>();
                format!("{name}{uses}")
            })
            .collect();
        said.sort();
        said
    }

    fn collect(&self, users: &[&Value], made: &Records, is_incomplete: bool, run: Option<&str>) -> Vec<String> {
        let left = Left { users, made, dependencies: &Records::new(), recorded: &[], indexed: &[], is_incomplete, run };
        let mut older = Vec::from_iter(collect(&self.variant("dev-2"), left));
        older.sort();
        older
    }
}

fn made<const N: usize>(records: [Value; N]) -> Records {
    records.map(|record| (name_of(&record).unwrap(), record)).into()
}

#[test]
fn test_a_library_is_named_as_its_file() {
    let record = |args: &[&str]| json!({ "name": "p_m", "compiler_args": args });
    assert_eq!(name_of(&record(&["rustc", "-Cextra-filename=-1f"])).as_deref(), Some("p_m-1f"));
    assert_eq!(name_of(&record(&["rustc"])), None, "no other library of that crate could be told from it");
    let names = used_by(&record(&["rustc", "--extern", "p_m=/deps/p_m-2c.dll", "--extern=noprelude:mid=/deps/libmid-3a.rmeta", "--extern", "std"]));
    assert!(names.contains(&"p_m-2c".to_string()) && names.contains(&"mid-3a".to_string()), "{names:?}");
}

/// Of a check only the libraries it compiled are its own: it finds the others by links to their records.
#[test]
fn test_the_libraries_a_check_compiled() {
    let ws = Ws::new();
    let scratch = ws.variant(".required_features-dev-2");
    fs::create_dir_all(scratch.join(".deps")).unwrap();
    let add = |name: &str, shard: PathBuf, fields: &[(&str, Value)]| {
        let mut record = ws.record(name, &[]);
        record["object_path"] = shard.join(format!("{name}.ridx")).display().to_string().into();
        fields.iter().for_each(|(field, value)| record[*field] = value.clone());
        fs::write(scratch.join(".deps").join(format!("{name}.json")), record.to_string()).unwrap();
    };
    add("mid-2", scratch.clone(), &[]);
    add("low-1", ws.variant("dev-2"), &[]);
    add("it-1", scratch.clone(), &[("target_kind", "test".into())]);
    add("either-1", scratch.clone(), &[("is_dependency", true.into())]);
    let (libraries, dependencies) = made_in(&scratch);
    assert_eq!((Vec::from_iter(libraries.into_keys()), Vec::from_iter(dependencies.into_keys())), (vec!["mid-2".to_string()], vec!["either-1".to_string()]));
}

#[test]
fn test_the_libraries_of_targets_behind_features_lie_beside_the_index() {
    let ws = Ws::new();
    ws.add("dev-2", ".deps", "low-1", &[]);
    let it = ws.record("it-1", &["mid-2", "low-1"]);
    let mut mid = ws.record("mid-2", &["side-2", "low-1"]);
    mid["object_path"] = "/scratch/mid-2.ridx".into();
    let compiled = made([mid, ws.record("side-2", &["low-1"]), ws.record("unused-2", &[])]);
    assert!(ws.collect(&[&it], &compiled, false, None).is_empty());
    assert_eq!(ws.beside(), ["mid-2 libside-2 liblow-1", "side-2 liblow-1"], "and not `low`, which the index has");

    // Nothing is compiled again, and what the fast path knows of them holds for this text of their records.
    let texts = || ["mid-2", "side-2"].map(|name| fs::read(dir(&ws.variant("dev-2")).join(format!("{name}.json"))).unwrap());
    let before = texts();
    assert_eq!(ws.collect(&[&it], &Records::new(), false, None), ["mid-2", "side-2"]);
    assert_eq!(texts(), before);

    // One that no target uses now goes.
    let it = ws.record("it-1", &["side-2"]);
    assert_eq!(ws.collect(&[&it], &Records::new(), false, None), ["side-2"]);
    assert_eq!(ws.beside(), ["side-2 liblow-1"]);
    ws.collect(&[], &Records::new(), false, None);
    assert!(!ws.variant("dev-2").join(EXTRA_DIR).exists());
}

/// Another variant can have the library as the texts are now, after a switch of the branch.
#[test]
fn test_a_library_is_taken_from_the_variant_with_the_text_of_now() {
    let ws = Ws::new();
    let it = ws.record("it-1", &["mid-2"]);
    ws.write("mid", "pub fn now() {}\n");
    ws.add("dev-1", ".extra/.deps", "mid-2", &["low-1"]);
    ws.write("mid", "pub fn before() {}\n");
    ws.add("dev-2", ".extra/.deps", "mid-2", &[]);
    assert_eq!(ws.collect(&[&it], &Records::new(), false, None), ["mid-2"]);
    assert_eq!(ws.beside(), ["mid-2"], "its own has the text on disk");
    ws.write("mid", "pub fn now() {}\n");
    assert!(is_recorded(&ws.variant("dev-2"), "mid-2") && !is_recorded(&ws.variant("dev-2"), "mid-3"));
    ws.collect(&[&it], &Records::new(), false, None);
    assert_eq!(ws.beside(), ["mid-2 liblow-1"]);
    // None has it: the one there is stays, and the fast path sees the edit.
    ws.write("mid", "pub fn later() {}\n");
    assert!(!is_recorded(&ws.variant("dev-2"), "mid-2"));
    ws.collect(&[&it], &Records::new(), false, None);
    assert_eq!(ws.beside(), ["mid-2 liblow-1"]);
}

/// A target that does not compile names no library that was compiled for it. The edit that mends one of them has to be seen.
#[test]
fn test_all_libraries_stay_while_a_target_does_not_compile() {
    let ws = Ws::new();
    let mut it = ws.record("it-1", &["mid-1"]);
    it["kept_from"] = "dev-1".into();
    assert!(ws.collect(&[&it], &made([ws.record("mid-2", &[])]), true, None).is_empty());
    assert_eq!(ws.collect(&[&it], &made([ws.record("side-2", &[])]), true, None), ["mid-2"]);
    assert_eq!(ws.beside(), ["mid-2", "side-2"]);

    // Mitts names them otherwise in each run, and those of the run before are not told from others.
    let of_run = |name: &str, run: &str| {
        let mut record = ws.record(name, &[]);
        record["run"] = run.into();
        record
    };
    assert!(ws.collect(&[&it], &made([of_run("mid-3", "1")]), true, Some("1")).is_empty());
    assert!(ws.collect(&[&it], &made([of_run("mid-4", "2")]), true, Some("2")).is_empty());
    assert_eq!(ws.beside(), ["mid-4"]);
}

/// The graph of the packages has the crates with the features of the check, and says nothing of what a target behind others
/// uses: neither an edit of a file that only its libraries have nor one of a crate that only they use reached it.
#[test]
fn test_a_target_is_behind_an_edit_that_only_its_libraries_see() {
    let ws = Ws::new();
    let has = |record: &Value| Behind::new(&ws.variant("dev-2")).has(record);
    let (it, plain, other) = (ws.record("it-1", &["mid-2"]), ws.record("plain-1", &["mid-1"]), ws.record("other-1", &["low-1"]));
    ws.write("low", "pub fn low() {}\n");
    ws.write("mid", "mod more;\n");
    ws.add("dev-2", ".deps", "low-1", &[]);
    ws.add("dev-2", ".deps", "mid-1", &["low-1"]);
    assert!(!has(&it), "there is no library beside the index");
    ws.add("dev-2", ".extra/.deps", "mid-2", &["side-2"]);
    ws.add("dev-2", ".extra/.deps", "side-2", &["low-1"]);
    assert!(![&it, &plain, &other].into_iter().any(has));
    ws.write("mid", "mod more; \n");
    assert!(has(&it) && !has(&plain));
    ws.write("mid", "mod more;\n");
    ws.write("low", "pub fn low() -> u8 {}\n");
    assert_eq!([&it, &plain, &other].map(has), [true, false, false], "the graph tells that `low` differs to those that use it by themselves");
}
