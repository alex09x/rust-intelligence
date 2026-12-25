/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The dependencies of targets behind features. With its feature such a target can use a crate that no other one uses, or ask for more
//! features of one. And as its check is one of its package alone, other crates can have fewer features there than in the check of the
//! workspace. Each of these is a build of its own with a key of its own, which the shards of the targets name. The index had none of them,
//! and in new text nothing was known of the crate, though it was there with more features.
//!
//! The index gets the builds it has nothing for. Of the others only the records lie beside it, with those of the libraries
//! ([`extra_libraries`](super::extra_libraries)): one that it has stands for each.

use super::direct::units::read_record;
use super::extra_libraries::{name_of, used_by, Records};
use super::last_good::rewrite;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Says in the record of a dependency that the index has it for targets behind features alone.
const GUEST: &str = "behind_features";
/// Has the keys of the builds that a dependency of the index stands for.
const STANDS_FOR: &str = "stands_for";

/// Whether the index has the dependency of `record` for targets behind features alone.
pub(super) fn is_guest(record: &Value) -> bool {
    record[GUEST] == true
}

/// Has `record` be of a dependency that the check of the workspace has, too. Whether it was not before.
pub(super) fn is_guest_no_more(record: &mut Value) -> bool {
    record.as_object_mut().is_some_and(|record| record.remove(GUEST).is_some())
}

/// The file in a variant with the names of the dependencies that the driver records nothing of: without the code of build scripts and macros
/// a crate of macros is compiled from a stub.
const UNRECORDED: &str = "unrecorded.json";

/// The names in the variants `dirs`.
pub(super) fn unrecorded(dirs: &[PathBuf]) -> BTreeSet<String> {
    let lists = dirs.iter().filter_map(|dir| serde_json::from_slice::<BTreeSet<String>>(&fs::read(dir.join(UNRECORDED)).ok()?).ok());
    lists.flatten().collect()
}

/// Notes `names` in `variant_out_dir`, with those there.
pub(super) fn note_unrecorded(variant_out_dir: &Path, names: impl Iterator<Item = String>) {
    let names: BTreeSet<String> = names.collect();
    if !names.is_empty() {
        let all = &names | &unrecorded(&[variant_out_dir.to_path_buf()]);
        let _ = fs::write(variant_out_dir.join(UNRECORDED), serde_json::to_vec(&all).unwrap_or_default());
    }
}

/// The record of the dependency `name` in one of `dirs`, whose shard is there.
pub(super) fn recorded(dirs: &[PathBuf], name: &str) -> Option<Value> {
    let is_whole = |record: &Value| record["is_dependency"] == true && record["object_path"].as_str().is_some_and(|shard| Path::new(shard).is_file());
    dirs.iter().find_map(|dir| read_record(&dir.join(format!("{name}.json"))).filter(is_whole))
}

/// A build of a crate that the index has.
struct Build {
    key: String,
    features: BTreeSet<String>,
    /// What it is compiled against: the build of each crate that the index has for it.
    uses: BTreeMap<Crate, String>,
}

impl Build {
    /// How many of the crates in `uses` are other builds here: a type of theirs is another one behind this build.
    fn differences(&self, uses: &BTreeMap<Crate, String>) -> usize {
        uses.iter().filter(|(krate, key)| self.uses.get(*krate).is_some_and(|other| other != *key)).count()
    }
}

/// The package of a build, its crate and what that is compiled for.
type Crate = [String; 3];

fn crate_of(record: &Value) -> Crate {
    ["source_root", "name", "target"].map(|field| text(record, field))
}

fn text(record: &Value, field: &str) -> String {
    record[field].as_str().unwrap_or_default().to_string()
}

fn features_of(record: &Value) -> BTreeSet<String> {
    record["enabled_features"].as_array().into_iter().flatten().filter_map(|feature| feature.as_str().map(str::to_string)).collect()
}

/// Finds a place in the index for each build that targets behind features use. A build stands for another of its crate that has no
/// feature more, when it is compiled against the same guests: else a type of theirs would be another one behind it. A guest has to have
/// the same builds of all crates that both use. One that the index has anyway can differ in these, and of several that do the one with
/// the fewest differences is taken.
struct Places<'a> {
    found: &'a Records,
    /// The dependencies that the check of the workspace has, by the names of their records.
    own: HashMap<String, (Crate, String)>,
    builds: HashMap<Crate, Vec<Build>>,
    /// The key of the build in the index that each of `found` is, or that stands for it.
    held: HashMap<&'a str, String>,
    /// The guests: the names of their records by their keys.
    guests: BTreeMap<String, &'a str>,
    /// The keys of the builds that one of the index stands for, by its key.
    stands_for: BTreeMap<String, BTreeSet<String>>,
}

impl<'a> Places<'a> {
    /// `own` are the records of the dependencies that the check of the workspace has.
    fn find<'o>(own: impl Iterator<Item = &'o Value>, found: &'a Records) -> Self {
        let own: Vec<&Value> = own.collect();
        let names = own.iter().filter_map(|record| Some((name_of(record)?, (crate_of(record), text(record, "unit_key"))))).collect();
        let mut places = Self { found, own: names, builds: HashMap::new(), held: HashMap::new(), guests: BTreeMap::new(), stands_for: BTreeMap::new() };
        for record in own {
            let uses = used_by(record).iter().filter_map(|used| places.own.get(used).cloned()).collect();
            let build = Build { key: text(record, "unit_key"), features: features_of(record), uses };
            places.builds.entry(crate_of(record)).or_default().push(build);
        }
        // Those with the most features first: they can stand for the rest.
        let mut names: Vec<(usize, &str)> = found.iter().map(|(name, record)| (features_of(record).len(), name.as_str())).collect();
        names.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        for (_, name) in names {
            places.hold(name);
        }
        places
    }

    /// The key of the build in the index that `name` is, or that stands for it. None of one that the index has anyway.
    fn hold(&mut self, name: &str) -> Option<String> {
        if let Some(held) = self.held.get(name) {
            return Some(held.clone());
        }
        let (name, record) = self.found.get_key_value(name)?;
        let key = text(record, "unit_key");
        self.held.insert(name, key.clone());
        let place = |used: &String| match self.found.get(used) {
            Some(record) => Some((crate_of(record), self.hold(used)?)),
            None => self.own.get(used).cloned(),
        };
        let uses: BTreeMap<Crate, String> = used_by(record).iter().filter_map(place).collect();
        let features = features_of(record);
        let builds = self.builds.entry(crate_of(record)).or_default();
        let has_guests = |build: &Build| uses.iter().filter(|(_, key)| self.guests.contains_key(*key)).all(|(krate, key)| build.uses.get(krate) == Some(key));
        let is_as_good = |build: &Build| has_guests(build) && (!self.guests.contains_key(&build.key) || build.differences(&uses) == 0);
        let fits = |build: &&Build| build.key == key || (features.is_subset(&build.features) && is_as_good(build));
        let best = builds.iter().filter(fits).min_by_key(|build| (build.key != key, build.differences(&uses), build.features.len(), build.key.clone()));
        let held = best.map_or_else(|| key.clone(), |build| build.key.clone());
        if held != key {
            self.stands_for.entry(held.clone()).or_default().insert(key);
            self.held.insert(name, held.clone());
        } else if best.is_none() {
            builds.push(Build { key: key.clone(), features, uses });
            self.guests.insert(key, name);
        }
        Some(held)
    }
}

/// Has the index in `variant_out_dir`, whose records are `indexed`, hold what its targets behind features use of `found`, and drops the
/// guests that none of them uses now. Returns the names of the others: a build of the index stands for each.
pub(super) fn settle<'a>(variant_out_dir: &Path, indexed: &[(PathBuf, Value)], found: &'a Records) -> BTreeSet<&'a str> {
    let dependencies = || indexed.iter().filter(|(_, record)| record["is_dependency"] == true);
    let places = Places::find(dependencies().map(|(_, record)| record).filter(|record| !is_guest(record)), found);
    let named = |mut record: Value| {
        match places.stands_for.get(record["unit_key"].as_str().unwrap_or_default()) {
            Some(others) => record[STANDS_FOR] = json!(others),
            None => _ = record.as_object_mut().map(|record| record.remove(STANDS_FOR)),
        }
        record
    };
    let mut there = HashSet::new();
    for (path, record) in dependencies() {
        let now = match (is_guest(record), places.guests.get(record["unit_key"].as_str().unwrap_or_default())) {
            (false, _) => named(record.clone()),
            (true, Some(name)) => guest(named(found[*name].clone())),
            (true, None) => {
                let _ = fs::remove_file(path);
                continue;
            }
        };
        if now != *record {
            rewrite(path, &now);
        }
        there.insert(path);
    }
    for name in places.guests.values() {
        let record = guest(named(found[*name].clone()));
        // The driver looks for a crate by its id, and for the file of a library (see `resolve_extern_and_crate_units`).
        for file in [name.to_string(), format!("{}_{}", text(&record, "name"), text(&record, "stable_crate_id"))] {
            let path = variant_out_dir.join(".deps").join(format!("{file}.json"));
            if !there.contains(&path) {
                rewrite(&path, &record);
            }
        }
    }
    found.keys().map(String::as_str).filter(|name| !places.guests.values().any(|guest| guest == name)).collect()
}

fn guest(mut record: Value) -> Value {
    record[GUEST] = true.into();
    record
}

#[cfg(test)]
#[path = "extra_dependencies_tests.rs"]
mod tests;
