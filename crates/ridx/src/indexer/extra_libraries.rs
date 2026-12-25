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
use super::extra_dependencies;
use super::last_good::{kept_from_elsewhere, object_of, rewrite, run_of, sidecars};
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

/// The directories of the variants, that of `variant_out_dir` first.
pub(super) fn variants(variant_out_dir: &Path) -> Vec<PathBuf> {
    let all = fs::read_dir(variant_out_dir.parent().unwrap_or(variant_out_dir)).into_iter().flatten().flatten().map(|variant| variant.path());
    std::iter::once(variant_out_dir.to_path_buf()).chain(all.filter(|other| other != variant_out_dir)).collect()
}

/// Where such records are: beside the index in `variant_out_dir`, and beside the other variants.
fn dirs(variant_out_dir: &Path) -> Vec<PathBuf> {
    let own = dir(variant_out_dir);
    let others = variants(variant_out_dir).into_iter().skip(1).map(|variant| dir(&variant)).filter(|other| other.is_dir());
    std::iter::once(own.clone()).chain(others).collect()
}

/// Whether the index in `variant` was made as one is now: a shard of another extractor has other things in it.
fn is_of_now(variant: &Path) -> bool {
    #[derive(serde::Deserialize)]
    struct Made {
        format_version: u32,
        #[serde(default)]
        extractor_revision: u32,
        driver_toolchain: Option<String>,
    }
    let made = fs::read(variant.join("variant_manifest.json")).ok().and_then(|manifest| serde_json::from_slice::<Made>(&manifest).ok());
    let now = (ridx_format::CURRENT_FORMAT_VERSION, ridx_format::EXTRACTOR_REVISION, super::cargo::driver_toolchain());
    made.is_some_and(|made| (made.format_version, made.extractor_revision, made.driver_toolchain) == now)
}

/// Where the records of dependencies are that targets behind features use, those of `variant_out_dir` first: some are in an index, some
/// beside one.
pub(super) fn dirs_of_dependencies(variant_out_dir: &Path) -> Vec<PathBuf> {
    let variants = variants(variant_out_dir).into_iter().filter(|variant| variant == variant_out_dir || is_of_now(variant));
    variants.flat_map(|variant| [variant.join(".deps"), dir(&variant)]).filter(|dir| dir.is_dir()).collect()
}

/// Puts the records in `dirs` beside the index in `scratch`, which has those of its variant: what is compiled there can use a crate that
/// Cargo finds compiled, and the driver names that by its record. Each has the name of its file in one record.
pub(super) fn link_others(dirs: &[PathBuf], scratch: &Path) {
    let to = dir(scratch);
    for dir in dirs {
        for (name, path) in recorded_in(dir).filter(|(name, _)| name.contains('-')) {
            let link = to.join(format!("{name}.json"));
            let is_there = link.exists() || scratch.join(".deps").join(format!("{name}.json")).exists();
            if !is_there && fs::hard_link(&path, &link).is_err() {
                let _ = fs::copy(&path, &link);
            }
        }
    }
}

/// Whether the library `name` is recorded beside a variant as it is on disk.
pub(super) fn is_recorded(variant_out_dir: &Path, name: &str) -> bool {
    dirs(variant_out_dir).iter().any(|dir| read_record(&dir.join(format!("{name}.json"))).is_some_and(|record| is_on_disk(&record)))
}

/// The records of all libraries beside the index in `variant_out_dir` and the other variants, and `made`.
pub(super) fn all(variant_out_dir: &Path, made: &Records) -> Vec<Value> {
    let recorded = dirs(variant_out_dir).into_iter().flat_map(|dir| recorded_in(&dir)).filter_map(|(_, path)| read_record(&path));
    recorded.filter(|record| record["is_dependency"] != true).chain(made.values().cloned()).collect()
}

/// Whether the record at `sidecar` is of a library beside the index.
pub(super) fn is_one(sidecar: &Path) -> bool {
    sidecar.parent().and_then(Path::parent).and_then(Path::file_name).is_some_and(|name| name == EXTRA_DIR)
}

/// What a check compiled into the directory `scratch`: the libraries of the workspace, and all dependencies that it has.
pub(super) fn made_in(scratch: &Path) -> (Records, Records) {
    let is_made = |record: &Value| record["is_dependency"] == false && record["target_kind"] == "lib" && object_of(record).is_some_and(|shard| shard.starts_with(scratch));
    let records = sidecars(&scratch.join(".deps"), SystemTime::UNIX_EPOCH).into_iter().map(|(_, record, _)| record);
    let named = records.filter(|record| record["is_dependency"] == true || is_made(record)).filter_map(|record| Some((name_of(&record)?, record)));
    let (mut libraries, mut dependencies) = (Records::new(), Records::new());
    named.for_each(|(name, record)| _ = if record["is_dependency"] == true { &mut dependencies } else { &mut libraries }.insert(name, record));
    (libraries, dependencies)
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
pub(super) fn used_by(record: &Value) -> Vec<String> {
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
    /// The dependencies it had.
    pub dependencies: &'a Records,
    /// Where the others are recorded that it could have found compiled.
    pub recorded: &'a [PathBuf],
    /// All records of the index, with their files.
    pub indexed: &'a [(PathBuf, Value)],
    /// Whether one of the targets did not compile.
    pub is_incomplete: bool,
    /// The run of Mitts, which names the units otherwise than the run before.
    pub run: Option<&'a str>,
}

/// Records beside the index in `variant_out_dir` the libraries its targets behind features use: as they were compiled now,
/// else as they were recorded before, here or beside another variant. While a target does not compile, all that were
/// compiled for one stay: the edit that mends one of them is a change then. Returns those that were not compiled now. The
/// dependencies they use get a place in the index, or beside it.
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
        let made = left.made.keys().chain(left.dependencies.keys()).cloned();
        queue.extend(made.chain(recorded_in(&dir).map(|(name, _)| name)).chain(kept).map(|name| (name, true)));
    }
    queue.extend(left.users.iter().filter(|user| !kept_from_elsewhere(user)).flat_map(|user| used_by(user)).map(|name| (name, false)));

    let guests: HashSet<String> = left.indexed.iter().filter(|(_, record)| extra_dependencies::is_guest(record)).filter_map(|(_, record)| name_of(record)).collect();
    let (mut names, mut older, mut dependencies) = (HashSet::new(), HashSet::new(), Records::new());
    while let Some((name, of_this_run)) = queue.pop() {
        let file = format!("{name}.json");
        if names.contains(&name) || dependencies.contains_key(&name) || (!guests.contains(&name) && variant_out_dir.join(".deps").join(&file).is_file()) {
            continue;
        }
        if let Some(record) = left.dependencies.get(&name).cloned().or_else(|| extra_dependencies::recorded(left.recorded, &name)) {
            queue.extend(used_by(&record).into_iter().map(|name| (name, of_this_run)));
            dependencies.insert(name, record);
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
    for name in extra_dependencies::settle(variant_out_dir, left.indexed, &dependencies) {
        let (path, record) = (dir.join(format!("{name}.json")), &dependencies[name]);
        if read_record(&path).as_ref() != Some(record) {
            rewrite(&path, record);
        }
        names.insert(name.to_string());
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
