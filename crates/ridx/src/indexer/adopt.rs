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
//! it, and their records name its libraries.

use super::last_good::{keep, kept_from_elsewhere, object_of};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// A workspace library of the variant.
struct Library {
    unit: String,
    package: (Value, Value),
}

/// The directory of the package a record is of, and the features it was compiled with.
fn package_of(record: &Value) -> (Value, Value) {
    (record["source_root"].clone(), record["enabled_features"].clone())
}

/// The units of each workspace library in the variant's sidecars, the one the variant's other units link most
/// first (one library can be built several times, for targets with different features).
fn variant_libraries(deps_dir: &Path) -> BTreeMap<String, Vec<Library>> {
    let sidecars: Vec<Value> = fs::read_dir(deps_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| super::replace_file::is_sidecar(p))
        .filter_map(|p| fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()))
        .collect();
    let mut links: BTreeMap<&str, usize> = BTreeMap::new();
    for j in &sidecars {
        for u in j["extern_units"].as_object().into_iter().flat_map(|m| m.values()).filter_map(|v| v.as_str()) {
            *links.entry(u).or_default() += 1;
        }
    }
    let mut libraries: BTreeMap<String, Vec<Library>> = BTreeMap::new();
    for j in &sidecars {
        if j["is_dependency"] == false && j["target_kind"] == "lib" {
            if let (Some(n), Some(u)) = (j["name"].as_str(), j["unit_key"].as_str()) {
                let list = libraries.entry(n.to_string()).or_default();
                if !list.iter().any(|l| l.unit == u) {
                    list.push(Library { unit: u.to_string(), package: package_of(j) });
                }
            }
        }
    }
    let linked = |library: &Library| links.get(library.unit.as_str()).copied().unwrap_or(0);
    for list in libraries.values_mut() {
        list.sort_by(|a, b| linked(b).cmp(&linked(a)).then_with(|| a.unit.cmp(&b.unit)));
    }
    libraries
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

/// Each workspace unit's `extern_units` in the variant's sidecars.
fn variant_unit_externs(deps_dir: &Path) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for entry in fs::read_dir(deps_dir).into_iter().flatten().flatten().filter(|e| super::replace_file::is_sidecar(&e.path())) {
        let Some(j) = fs::read(entry.path()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
        if j["is_dependency"] != false {
            continue;
        }
        if let (Some(u), Some(ext)) = (j["unit_key"].as_str(), j["extern_units"].as_object()) {
            out.insert(u.to_string(), ext.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect());
        }
    }
    out
}

/// Moves the units of `records` into `variant_out_dir`, in place of what it has of them: the shards, and the records, which
/// name the variant's libraries then. One that keeps an older index, of another variant perhaps, has it from this one: the
/// check with its features was made here, and failed.
pub(super) fn adopt(records: &[PathBuf], variant_out_dir: &Path) {
    if records.is_empty() {
        return;
    }
    let to = variant_out_dir.join(".deps");
    let libraries = variant_libraries(&to);
    let unit_externs = variant_unit_externs(&to);
    for path in records {
        let Some(mut j) = fs::read(path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
        let Some(made) = object_of(&j) else { continue };
        let shard = variant_out_dir.join(made.file_name().unwrap_or_default());
        // A unit has several records, and the first of them moved its shard.
        if made != shard && made.is_file() && fs::rename(&made, &shard).is_err() {
            continue;
        }
        repoint_units(&mut j, &libraries);
        link_transitive(&mut j, &unit_externs, &libraries);
        j["object_path"] = json!(shard.display().to_string());
        if kept_from_elsewhere(&j) {
            keep(&mut j, variant_out_dir);
        }
        if let Ok(bytes) = serde_json::to_vec(&j) {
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
