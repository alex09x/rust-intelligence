/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! How the units that a check of their own compiled beside a variant (`required_features`) join it: their shards move into
//! it, and their records name its libraries. The records of those the fast path compiles come to name them the same way.

use super::last_good::{keep, kept_from_elsewhere, object_of, sidecars};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A workspace library of the variant.
struct Library {
    unit: String,
    package: (Value, Value),
}

/// The directory of the package a record is of, and the features it was compiled with.
fn package_of(record: &Value) -> (Value, Value) {
    (record["source_root"].clone(), record["enabled_features"].clone())
}

/// The libraries of the workspace that a variant holds.
#[derive(Default)]
pub(super) struct Libraries {
    /// The units of each, the one the other units link most first (one library can be built several times, for targets with
    /// different features).
    units: BTreeMap<String, Vec<Library>>,
    /// The `extern_units` of each unit of the workspace.
    externs: BTreeMap<String, BTreeMap<String, String>>,
    /// Those of each library beside the index.
    beside: BTreeMap<String, BTreeMap<String, String>>,
}

/// The `extern_units` of `record`.
fn externs_of(record: &Value) -> BTreeMap<String, String> {
    record["extern_units"].as_object().into_iter().flatten().filter_map(|(name, unit)| Some((name.clone(), unit.as_str()?.to_string()))).collect()
}

impl Libraries {
    /// Those of the variant whose units have `records`, one record for each. `beside` are the records of the libraries beside
    /// its index (`extra_libraries`).
    pub(super) fn of(records: &[Value], beside: &[Value]) -> Self {
        let mut links: BTreeMap<String, usize> = BTreeMap::new();
        let mut libraries = Self::default();
        let is_library_now = |of: &Value, like: &Value| of["target_kind"] == "lib" && of["name"] == like["name"] && package_of(of) == package_of(like) && !kept_from_elsewhere(of);
        libraries.beside.extend(beside.iter().filter_map(|record| Some((record["unit_key"].as_str()?.to_string(), externs_of(record)))));
        for record in records.iter().filter(|record| record["is_dependency"] == false) {
            let Some(unit) = record["unit_key"].as_str() else { continue };
            let externs = externs_of(record);
            for linked in externs.values() {
                *links.entry(linked.clone()).or_default() += 1;
            }
            libraries.externs.insert(unit.to_string(), externs);
            // One kept from before goes, now that it was compiled again: the library of a program of another version of its package.
            let is_superseded = kept_from_elsewhere(record) && records.iter().any(|of| is_library_now(of, record));
            if let Some(name) = record["name"].as_str().filter(|_| record["target_kind"] == "lib" && !is_superseded) {
                libraries.units.entry(name.to_string()).or_default().push(Library { unit: unit.to_string(), package: package_of(record) });
            }
        }
        let linked = |library: &Library| links.get(library.unit.as_str()).copied().unwrap_or(0);
        for units in libraries.units.values_mut() {
            units.sort_by(|a, b| linked(b).cmp(&linked(a)).then_with(|| a.unit.cmp(&b.unit)));
        }
        libraries
    }

    /// Has `record`, of a unit that was compiled against other libraries, name these.
    pub(super) fn join(&self, record: &mut Value) {
        link_beside(record, &self.beside);
        repoint_units(record, &self.units);
        link_transitive(record, &self.externs, &self.units);
    }
}

/// Adds to a sidecar's `extern_units` what the libraries `beside` the index name that it links. With its feature such a library
/// can use, and re-export, a crate that the library of the index does not.
fn link_beside(sidecar: &mut Value, beside: &BTreeMap<String, BTreeMap<String, String>>) {
    let Some(ext) = sidecar["extern_units"].as_object_mut() else { return };
    let mut queue: Vec<String> = ext.values().filter_map(|unit| unit.as_str().map(str::to_string)).collect();
    let mut seen = BTreeSet::new();
    while let Some(unit) = queue.pop() {
        let Some(externs) = beside.get(&unit).filter(|_| seen.insert(unit)) else { continue };
        for (name, unit) in externs.iter().filter(|(name, _)| !name.contains('-')) {
            ext.entry(name.clone()).or_insert_with(|| json!(unit));
            queue.push(unit.clone());
        }
    }
}

/// Points a sidecar's workspace libraries at the variant's units of the same crates: `extern_units` at the one it
/// names, else at that of its own package and features, else at the most linked one; `dependencies` at all of them,
/// so each is reachable from the shard. The shard's references keep naming the libraries built with the extra
/// features; the workspace matches such a reference, whose unit it does not hold, through the shard's `extern_units`.
fn repoint_units(sidecar: &mut Value, libraries: &BTreeMap<String, Vec<Library>>) {
    let package = package_of(sidecar);
    let unit_for = |name: &str, unit: &Value| {
        let named = libraries.get(name)?;
        let library = named.iter().find(|l| *unit == l.unit).or_else(|| named.iter().find(|l| l.package == package)).or(named.first())?;
        Some(json!(library.unit))
    };
    for (k, v) in sidecar["extern_units"].as_object_mut().into_iter().flatten() {
        if let Some(unit) = unit_for(k.split('-').next().unwrap_or(k), v) {
            *v = unit;
        }
    }
    // A flat list of crate names, each followed by its unit key when it has one.
    let is_key = |v: &Value| v.as_str().is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    if let Some(deps) = sidecar["dependencies"].as_array_mut() {
        let mut names = BTreeSet::new();
        for i in 0..deps.len().saturating_sub(1) {
            let Some(name) = deps[i].as_str().filter(|_| is_key(&deps[i + 1])).map(str::to_string) else { continue };
            if let Some(unit) = unit_for(&name, &deps[i + 1]) {
                deps[i + 1] = unit;
                names.insert(name);
            }
        }
        for name in names {
            for library in &libraries[&name] {
                if !deps.iter().any(|unit| *unit == library.unit) {
                    deps.extend([json!(name), json!(library.unit)]);
                }
            }
        }
    }
}

/// Adds to a sidecar's `extern_units` the workspace libraries its linked units reach in turn (`clap_builder` behind
/// `clap`), from the variant's sidecars (`unit_externs`: unit key → that unit's `extern_units`). The shard's
/// references name such libraries too.
fn link_transitive(sidecar: &mut Value, unit_externs: &BTreeMap<String, BTreeMap<String, String>>, libraries: &BTreeMap<String, Vec<Library>>) {
    let Some(ext) = sidecar["extern_units"].as_object_mut() else { return };
    let mut queue: Vec<String> = ext.values().filter_map(|v| v.as_str().map(str::to_string)).collect();
    let mut seen: BTreeSet<String> = queue.iter().cloned().collect();
    while let Some(unit) = queue.pop() {
        for (name, u) in unit_externs.get(&unit).into_iter().flatten() {
            let name = name.split('-').next().unwrap_or(name);
            if libraries.contains_key(name) && !ext.contains_key(name) {
                ext.insert(name.to_string(), json!(u));
            }
            if seen.insert(u.clone()) {
                queue.push(u.clone());
            }
        }
    }
}

/// Moves the units of `records` into `variant_out_dir`, in place of what it has of them: the shards, and the records, which
/// name the variant's libraries then. One that keeps an older index, of another variant perhaps, has it from this one: the
/// check with its features was made here, and failed. `beside` are the records of the libraries beside the index.
pub(super) fn adopt(records: &[PathBuf], variant_out_dir: &Path, beside: &[Value]) {
    if records.is_empty() {
        return;
    }
    let to = variant_out_dir.join(".deps");
    let records: Vec<(&PathBuf, Value)> = records.iter().filter_map(|path| Some((path, serde_json::from_slice(&fs::read(path).ok()?).ok()?))).collect();
    // A unit has several records. The one named after its shard is always current.
    let is_first = |path: &Path, record: &Value| object_of(record).is_some_and(|shard| shard.file_stem() == path.file_stem());
    // One library of these can use another.
    let mut current: Vec<Value> = records.iter().filter(|(path, record)| is_first(path, record)).map(|(_, record)| record.clone()).collect();
    let joining: HashSet<String> = current.iter().filter_map(|record| record["unit_key"].as_str().map(str::to_string)).collect();
    let stays = |record: &Value| !record["unit_key"].as_str().is_some_and(|unit| joining.contains(unit));
    current.extend(sidecars(&to, SystemTime::UNIX_EPOCH).into_iter().filter(|(path, record, _)| is_first(path, record) && stays(record)).map(|(_, record, _)| record));
    let libraries = Libraries::of(&current, beside);
    for (path, mut j) in records {
        let Some(made) = object_of(&j) else { continue };
        let shard = variant_out_dir.join(made.file_name().unwrap_or_default());
        // A unit has several records, and the first of them moved its shard.
        if made != shard && made.is_file() && fs::rename(&made, &shard).is_err() {
            continue;
        }
        libraries.join(&mut j);
        j["object_path"] = json!(shard.display().to_string());
        if kept_from_elsewhere(&j) {
            keep(&mut j, variant_out_dir);
        }
        // As it is written again when a later run takes the unit over (`feature_seed::copy_seeded_group`): what the fast path
        // knows of the unit holds for this text of the record.
        if let Ok(bytes) = serde_json::to_vec_pretty(&j) {
            let _ = super::replace_file::write_replacing(&to.join(path.file_name().unwrap_or_default()), &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(unit: &str, root: &str, features: Value) -> Library {
        Library { unit: unit.to_string(), package: (json!(root), features) }
    }

    #[test]
    fn test_repoint_units_to_variant_libraries() {
        let (aa, ss, main, other) = ("aaaaaaaaaaaaaaaa", "5555555555555555", "0123456789abcdef", "1111111111111111");
        let libs = BTreeMap::from([("clap".to_string(), vec![library(main, "/w/clap", json!([])), library(other, "/w/clap", json!(["cargo"]))])]);
        let side = |clap: &str, root: &str| {
            let (units, dependencies) = (json!({ "clap": clap, "clap-9edd": clap, "shlex": ss }), json!(["clap_cargo", "clap", clap, "shlex", ss]));
            json!({ "source_root": root, "enabled_features": ["cargo"], "extern_units": units, "dependencies": dependencies })
        };
        let repointed = |mut side: Value| {
            repoint_units(&mut side, &libs);
            // Again, as one that does not build is in each run.
            repoint_units(&mut side, &libs);
            side
        };
        let pointing = |clap: &str, root: &str, rest: &str| {
            let mut expected = side(clap, root);
            expected["dependencies"].as_array_mut().unwrap().extend([json!("clap"), json!(rest)]);
            expected
        };
        assert_eq!(repointed(side(aa, "/w/app")), pointing(main, "/w/app", other), "the most linked");
        assert_eq!(repointed(side(aa, "/w/clap")), pointing(other, "/w/clap", main), "that of the package with the features of the unit");
        assert_eq!(repointed(side(other, "/w/app")), pointing(other, "/w/app", main), "the one it names");
    }

    #[test]
    fn test_link_what_only_the_libraries_beside_the_index_use() {
        let record = |unit: &str, name: &str, externs: Value| json!({ "unit_key": unit, "name": name, "target_kind": "lib", "is_dependency": false, "source_root": name, "extern_units": externs });
        let (none, low) = (json!({}), json!({ "low": "l1", "low-0a": "l1" }));
        let index = [record("m1", "mid", none.clone()), record("l1", "low", none.clone()), record("a1", "app", json!({ "mid": "m1", "mid-0b": "m1" }))];
        let beside = [record("m2", "mid", json!({ "side": "s2", "side-0c": "s2", "either": "e1" })), record("s2", "side", low), record("x2", "unused", json!({ "other": "o1" }))];
        let mut it = json!({ "extern_units": { "mid": "m2", "mid-0d": "m2" } });
        Libraries::of(&index, &beside).join(&mut it);
        assert_eq!(it["extern_units"], json!({ "mid": "m1", "mid-0d": "m1", "side": "s2", "either": "e1", "low": "l1" }));
    }

    /// Each was made to name the library `low` of the index, though the one it was compiled against came with it.
    #[test]
    fn test_libraries_that_join_together_name_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let (variant, scratch) = (dir.path().join("dev-1"), dir.path().join("scratch"));
        let add = |to: &Path, name: &str, unit: &str, features: Value, externs: Value| {
            let shard = to.join(format!("{name}.ridx"));
            let krate = name.split('-').next().unwrap();
            fs::create_dir_all(to.join(".deps")).unwrap();
            fs::write(&shard, "").unwrap();
            let record = json!({ "unit_key": unit, "name": krate, "target_kind": "lib", "is_dependency": false, "source_root": krate, "enabled_features": features,
                "extern_units": externs, "object_path": shard.display().to_string() });
            let path = to.join(".deps").join(format!("{name}.json"));
            fs::write(&path, record.to_string()).unwrap();
            path
        };
        add(&variant, "low-1", "l1", json!([]), json!({}));
        add(&variant, "mid-1", "m1", json!([]), json!({ "low": "l1", "low-1": "l1" }));
        let made = [add(&scratch, "low-2", "l2", json!(["more"]), json!({})), add(&scratch, "mid-2", "m2", json!(["more"]), json!({ "low": "l2", "low-2": "l2" }))];
        adopt(&made, &variant, &[]);
        let read = |name: &str| serde_json::from_slice::<Value>(&fs::read(variant.join(".deps").join(format!("{name}.json"))).unwrap()).unwrap();
        assert_eq!(read("mid-2")["extern_units"], json!({ "low": "l2", "low-2": "l2" }));
        assert_eq!(read("low-2")["object_path"], variant.join("low-2.ridx").display().to_string());
        assert!(variant.join("mid-2.ridx").is_file() && !scratch.join("mid-2.ridx").exists());
    }

    /// The library of a program is there as it was before until its new one joined. Another target named it, and it went.
    #[test]
    fn test_a_library_that_was_compiled_again_is_named_as_it_is_now() {
        let record = |unit: &str, kind: &str, externs: Value| json!({ "unit_key": unit, "name": unit, "target_kind": kind, "is_dependency": false, "source_root": "app", "enabled_features": ["cli"], "extern_units": externs });
        let library = |unit: &str, before: &[(&str, Value)]| {
            let mut library = record(unit, "lib", json!({}));
            library["name"] = "app".into();
            before.iter().for_each(|(field, value)| library[*field] = value.clone());
            library
        };
        let kept = [("kept_from", json!("dev-1"))];
        let mut before = record("t1", "bin", json!({ "app": "a1" }));
        before["kept_from"] = "dev-1".into();
        for (index, named) in [(vec![library("a1", &kept), library("a2", &[]), before.clone()], "a2"), (vec![library("a1", &kept), before], "a1")] {
            let mut it = record("d2", "example", json!({ "app": "beside" }));
            Libraries::of(&index, &[]).join(&mut it);
            assert_eq!(it["extern_units"]["app"], named);
        }
    }

    #[test]
    fn test_link_transitive_libraries() {
        let mut side = json!({ "extern_units": { "clap": "c1", "shlex": "s1" } });
        let unit_externs = BTreeMap::from([
            ("c1".to_string(), BTreeMap::from([("clap_builder".to_string(), "b1".to_string())])),
            ("b1".to_string(), BTreeMap::from([("clap_lex".to_string(), "l1".to_string())])),
        ]);
        let libs = ["clap_builder", "clap_lex"].map(|name| (name.to_string(), Vec::new())).into();
        link_transitive(&mut side, &unit_externs, &libs);
        assert_eq!(side, json!({ "extern_units": { "clap": "c1", "shlex": "s1", "clap_builder": "b1", "clap_lex": "l1" } }));
    }
}
