/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The libraries that only targets behind features use. A test that requires `mid/extra` has a library `mid` of its own, with
//! the feature and perhaps with modules no other unit has. The index holds each library as the check of the workspace
//! compiles it, and what the driver recorded of the others lies beside it (`ridx_format::EXTRA_DIR`). By these records the
//! fast path compiles such a target, and an edit of a module that only they have is a change. Without them each save of a
//! crate such a target uses ran the builder.

use super::direct::libraries::{externs, file_stem};
use super::direct::units::{hash_matches, read_record, source_hashes};
use super::last_good::{kept_from_elsewhere, object_of, run_of, sidecars};
use super::replace_file::{is_sidecar, write_replacing};
use ridx_format::EXTRA_DIR;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The records of libraries, by their files: `mid-1f` for `libmid-1f.rmeta`.
pub(super) type Records = BTreeMap<String, Value>;

/// Where the records of those beside the index in `variant_out_dir` are.
pub(super) fn dir(variant_out_dir: &Path) -> PathBuf {
    variant_out_dir.join(EXTRA_DIR).join(".deps")
}

/// Where such records are: beside the index in `variant_out_dir`, and beside the other variants.
fn dirs(variant_out_dir: &Path) -> Vec<PathBuf> {
    let own = dir(variant_out_dir);
    let variants = fs::read_dir(variant_out_dir.parent().unwrap_or(variant_out_dir)).into_iter().flatten().flatten();
    let others: Vec<PathBuf> = variants.map(|variant| dir(&variant.path())).filter(|other| *other != own && other.is_dir()).collect();
    std::iter::once(own).chain(others).collect()
}

/// Whether the library `name` is recorded beside a variant as it is on disk.
pub(super) fn is_recorded(variant_out_dir: &Path, name: &str) -> bool {
    dirs(variant_out_dir).iter().any(|dir| read_record(&dir.join(format!("{name}.json"))).is_some_and(|record| is_on_disk(&record)))
}

/// The records of all libraries beside the index in `variant_out_dir` and the other variants, and `made`.
pub(super) fn all(variant_out_dir: &Path, made: &Records) -> Vec<Value> {
    let recorded = dirs(variant_out_dir).into_iter().flat_map(|dir| recorded_in(&dir)).filter_map(|(_, path)| read_record(&path));
    recorded.chain(made.values().cloned()).collect()
}

/// Whether the record at `sidecar` is of a library beside the index.
pub(super) fn is_one(sidecar: &Path) -> bool {
    sidecar.parent().and_then(Path::parent).and_then(Path::file_name).is_some_and(|name| name == EXTRA_DIR)
}

/// The libraries of the workspace that a check compiled into the directory `scratch`.
pub(super) fn made_in(scratch: &Path) -> Records {
    let is_made = |record: &Value| record["is_dependency"] == false && record["target_kind"] == "lib" && object_of(record).is_some_and(|shard| shard.starts_with(scratch));
    let records = sidecars(&scratch.join(".deps"), SystemTime::UNIX_EPOCH).into_iter().map(|(_, record, _)| record);
    records.filter(is_made).filter_map(|record| Some((name_of(&record)?, record))).collect()
}

pub(super) fn args_of(record: &Value) -> Vec<String> {
    record["compiler_args"].as_array().into_iter().flatten().filter_map(|arg| arg.as_str().map(str::to_string)).collect()
}

/// The name of the record of a library. A file with only the name of the crate does not tell it from the one in the index.
pub(super) fn name_of(record: &Value) -> Option<String> {
    let krate = record["name"].as_str()?;
    let file = file_stem(krate, &args_of(record));
    file.strip_prefix("lib").filter(|name| *name != krate).map(str::to_string)
}

/// The names that the records of the libraries have which the unit of `record` was compiled against.
fn used_by(record: &Value) -> Vec<String> {
    let args = args_of(record);
    let files = externs(&args).into_iter().filter_map(|(_, file)| file?.file_stem()?.to_str());
    // On Windows the library of a macro has no `lib` before its name.
    files.flat_map(|file| [file.strip_prefix("lib"), Some(file)]).flatten().map(str::to_string).collect()
}

/// The records in `dir`: the name and the path of each.
fn recorded_in(dir: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    let paths = fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| is_sidecar(path));
    paths.filter_map(|path| Some((path.file_stem()?.to_str()?.to_string(), path)))
}

/// Whether the unit of `record` has the text on disk.
pub(super) fn is_on_disk(record: &Value) -> bool {
    let is_same = |file: &str| record["file_hashes"][file].as_u64().is_some_and(|hash| fs::read(file).is_ok_and(|text| hash_matches(source_hashes(&text), hash)));
    record["own_sources"].as_array().into_iter().flatten().filter_map(Value::as_str).all(is_same)
}

/// What a check of targets behind features left.
pub(super) struct Left<'a> {
    /// The records of these targets in the index, and of the libraries it holds for the programs among them.
    pub users: &'a [&'a Value],
    /// The libraries the check compiled.
    pub made: &'a Records,
    /// Whether one of the targets did not compile.
    pub is_incomplete: bool,
    /// The run of Mitts, which names the units otherwise than the run before.
    pub run: Option<&'a str>,
}

/// Records beside the index in `variant_out_dir` the libraries its targets behind features use: as they were compiled now,
/// else as they were recorded before, here or beside another variant. While a target does not compile, all that were
/// compiled for one stay: the edit that mends one of them is a change then. Returns those that were not compiled now.
pub(super) fn collect(variant_out_dir: &Path, left: Left) -> HashSet<String> {
    let (dir, dirs) = (dir(variant_out_dir), dirs(variant_out_dir));
    let _ = fs::create_dir_all(&dir);
    let recorded = |name: &str| {
        let mut first = None;
        for path in dirs.iter().map(|dir| dir.join(format!("{name}.json"))) {
            let Ok(bytes) = fs::read(&path) else { continue };
            let Ok(record) = serde_json::from_slice::<Value>(&bytes) else { continue };
            if is_on_disk(&record) {
                return Some((path, bytes, record));
            }
            first = first.or(Some((path, bytes, record)));
        }
        first
    };

    // The last ones first. A unit that did not compile can name the libraries of an earlier run of Mitts.
    let mut queue: Vec<(String, bool)> = Vec::new();
    if left.is_incomplete {
        let kept = left.users.iter().filter(|user| kept_from_elsewhere(user)).flat_map(|user| used_by(user));
        queue.extend(left.made.keys().cloned().chain(recorded_in(&dir).map(|(name, _)| name)).chain(kept).map(|name| (name, true)));
    }
    queue.extend(left.users.iter().filter(|user| !kept_from_elsewhere(user)).flat_map(|user| used_by(user)).map(|name| (name, false)));

    let (mut names, mut older) = (HashSet::new(), HashSet::new());
    while let Some((name, of_this_run)) = queue.pop() {
        let file = format!("{name}.json");
        if names.contains(&name) || variant_out_dir.join(".deps").join(&file).is_file() {
            continue;
        }
        let record = if let Some(made) = left.made.get(&name) {
            let mut record = made.clone();
            record.as_object_mut().map(|record| record.remove("object_path"));
            let _ = write_replacing(&dir.join(&file), &serde_json::to_vec_pretty(&record).unwrap_or_default());
            record
        } else {
            let Some((path, bytes, record)) = recorded(&name) else { continue };
            if of_this_run && run_of(&record) != left.run {
                continue;
            }
            // As it is: what the fast path knows of the library holds for this text of the record.
            if path != dir.join(&file) {
                let _ = write_replacing(&dir.join(&file), &bytes);
            }
            older.insert(name.clone());
            record
        };
        queue.extend(used_by(&record).into_iter().map(|name| (name, of_this_run)));
        names.insert(name);
    }
    for (_, path) in recorded_in(&dir).filter(|(name, _)| !names.contains(name)) {
        let _ = fs::remove_file(path);
    }
    if names.is_empty() {
        forget(variant_out_dir);
    }
    older
}

/// No target of the index in `variant_out_dir` is behind features.
pub(super) fn forget(variant_out_dir: &Path) {
    let _ = fs::remove_dir_all(variant_out_dir.join(EXTRA_DIR));
}

/// Tells which targets of the index in `variant_out_dir` were compiled against another text of the libraries beside it. The
/// graph of the packages tells that of the others: it has the crates they use with the features of the check.
pub(super) struct Behind<'a> {
    variant_out_dir: &'a Path,
    /// The libraries beside it.
    beside: HashSet<String>,
    /// What is known of the libraries.
    known: HashMap<String, bool>,
}

impl<'a> Behind<'a> {
    pub(super) fn new(variant_out_dir: &'a Path) -> Self {
        Self { variant_out_dir, beside: recorded_in(&dir(variant_out_dir)).map(|(name, _)| name).collect(), known: HashMap::new() }
    }

    /// Whether the unit of `record` was.
    pub(super) fn has(&mut self, record: &Value) -> bool {
        !self.beside.is_empty() && used_by(record).iter().any(|name| self.is_other(name, false))
    }

    /// Whether the library `name`, or one it uses, has another text now. One in the index counts when it is `below` one beside
    /// it.
    fn is_other(&mut self, name: &str, below: bool) -> bool {
        let is_beside = self.beside.contains(name);
        if !is_beside && !below {
            return false;
        }
        if let Some(is_other) = self.known.get(name) {
            return *is_other;
        }
        let records = if is_beside { dir(self.variant_out_dir) } else { self.variant_out_dir.join(".deps") };
        let record = read_record(&records.join(format!("{name}.json"))).filter(|record| record["is_dependency"] != true);
        let is_other = record.is_some_and(|record| !is_on_disk(&record) || used_by(&record).iter().any(|name| self.is_other(name, true)));
        self.known.insert(name.to_string(), is_other);
        is_other
    }
}

#[cfg(test)]
#[path = "extra_libraries_tests.rs"]
mod tests;
