/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The check of the targets behind features (`required_features`), each on its own with exactly those it requires. Its own
//! shard joins the variant, and with a program the library of its package as the program has it; the other crates keep the
//! variant's feature set, and what they are with these features is only recorded (`extra_libraries`).

use super::adopt::adopt;
use super::builder::{without_keep_going, IndexBuilder};
use super::cargo_units::{hash_of, is_of, Units, NAME_UNITS};
use super::check::Check;
use super::direct::{after_cargo::Told, units::read_record, waiting::Waiting};
use super::extra_dependencies::{self, is_guest};
use super::extra_libraries::{self, is_on_disk, used_by, Left, Records};
use super::last_good::{delete, kept_from_elsewhere, object_of, pick_sidecars, rebuilt, rewrite, settle_after_check, sidecars, unit_of, Checked, STALE_DIR};
use super::not_indexed::Notes;
use super::required_features::{check_args, SkippedTarget, SkippedTargets};
use ridx_format::{EXTRA_DIR, KEEP_RUN_ENV};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::SystemTime;

/// Lets Mitts cache units compiled through a rustc wrapper (off by default: it cannot know the wrapper is deterministic).
pub(super) const MITTS_WRAPPER_CACHE_ENV: &str = "MITTS_RUSTC_WRAPPER_CACHE";
/// Namespaces Mitts's wrapper cache.
const MITTS_WRAPPER_SALT_ENV: &str = "MITTS_RUSTC_WRAPPER_SALT";

/// What the check of the targets left.
struct Compiled {
    /// Those that did not compile.
    missing: SkippedTargets,
    /// The libraries compiled for them.
    libraries: Records,
    /// The dependencies of all targets.
    dependencies: Records,
    /// The names of the units that Cargo found compiled.
    found: HashSet<String>,
    /// What the builder said of the ones that did not compile, when it tried them last.
    messages: String,
    /// When that was.
    began: SystemTime,
}

impl SkippedTargets {
    /// Those that were not compiled into `dir` since `started`.
    fn missing_in(&self, dir: &Path, started: SystemTime) -> Self {
        let compiled = rebuilt(&sidecars(&dir.join(".deps"), started), self);
        let targets = self.targets.iter().filter(|t| !compiled.keys().any(|unit| t.is(unit))).cloned().collect();
        Self { targets, features: self.features.clone(), members: self.members.clone(), rust_version: self.rust_version.clone() }
    }

    /// Has those indexed in `variant_out_dir` that the check `checked` of the run that began at `started` left out. `older` are
    /// the names of the units that this check has as they were before.
    pub(super) fn index(&self, check: &Check, manifest_path: &Path, variant_out_dir: &Path, checked: &Checked, started: SystemTime, mut older: HashSet<String>) -> Told {
        Waiting::default().write(variant_out_dir);
        if self.targets.is_empty() {
            extra_libraries::forget(variant_out_dir);
            return Told { older, found: HashSet::new() };
        }
        // One that check compiled after all (another package enabled its features) keeps that shard.
        let left_out = self.missing_in(variant_out_dir, started);
        let recorded = extra_libraries::dirs_of_dependencies(variant_out_dir);
        let done = if left_out.targets.is_empty() {
            Compiled { missing: left_out, libraries: Records::new(), dependencies: Records::new(), found: HashSet::new(), messages: String::new(), began: started }
        } else {
            left_out.compile(check, manifest_path, variant_out_dir, &checked.taken, &recorded)
        };
        let missing = &done.missing;
        // With other features than before, a library compiled now is not the unit that was kept for its program.
        let superseded = |record: &Value| kept_from_elsewhere(record) && self.have_library(record) && !missing.have_library(record);
        delete(variant_out_dir, &pick_sidecars(variant_out_dir, superseded));
        // Such a target got its last index back after the check, and may be here under another name now.
        settle_after_check(variant_out_dir, &Checked::since(started, true), self, &variant_out_dir.join(STALE_DIR), None);

        let records_in = |dir: &Path| sidecars(dir, started).into_iter().map(|(path, record, _)| (path, record)).collect::<Vec<_>>();
        let indexed = records_in(&variant_out_dir.join(".deps"));
        let users: Vec<&Value> = indexed.iter().map(|(_, record)| record).filter(|record| self.have_one(record)).collect();
        let run = check.envs.iter().find(|(name, _)| name == KEEP_RUN_ENV).map(|(_, run)| run.as_str());
        let is_incomplete = !missing.targets.is_empty();
        let left = Left { users: &users, made: &done.libraries, dependencies: &done.dependencies, recorded: &recorded, indexed: &indexed, is_incomplete, run };
        older.extend(extra_libraries::collect(variant_out_dir, left));
        older.extend(users.iter().filter(|user| self.have_library(user)).filter_map(|user| extra_libraries::name_of(user)).filter(|name| !done.libraries.contains_key(name)));
        older.retain(|name| !done.found.contains(name));
        if !missing.targets.is_empty() && !done.messages.is_empty() {
            let beside = records_in(&extra_libraries::dir(variant_out_dir));
            let records: Vec<Value> = indexed.into_iter().chain(beside).map(|(_, record)| record).collect();
            Waiting::new(&missing.targets, &missing.failed(&done.messages), &records, done.began).write(variant_out_dir);
        }
        Told { older, found: done.found }
    }

    /// Checks them with their features, and puts their own shards into `variant_out_dir`. Those that do not compile are
    /// reported, and keep the index they have there. `taken` are the records this run took over from other variants, and `recorded` has
    /// the directories with those of dependencies.
    fn compile(&self, check: &Check, manifest_path: &Path, variant_out_dir: &Path, taken: &HashMap<PathBuf, PathBuf>, recorded: &[PathBuf]) -> Compiled {
        eprintln!("  Extra targets  : {} with required features", self.targets.len());
        let scratch = variant_out_dir.with_file_name(format!(".required_features-{}", variant_out_dir.file_name().unwrap_or_default().to_string_lossy()));
        // The driver knows the crates of a unit by their records, and what the main check compiled is not compiled again.
        // The records of the targets themselves are written here.
        let _ = fs::remove_dir_all(&scratch);
        for records in [Path::new(".deps"), &Path::new(EXTRA_DIR).join(".deps")] {
            let _ = fs::create_dir_all(scratch.join(records));
            let _ = super::session::link_files(&variant_out_dir.join(records), &scratch.join(records));
        }
        extra_libraries::link_others(recorded, &scratch);
        let is_own = |record: &Value| unit_of(record).is_some_and(|unit| self.have(&unit));
        for record in pick_sidecars(&scratch, is_own) {
            let _ = fs::remove_file(record);
        }
        // The cache is scoped to this run: units cached by an earlier run (the variant was removed, the cache kept)
        // would be served without running the driver and leave the targets without shards, and the uncached retry
        // below would find them fresh and not compile them either.
        let nonce = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let salt = format!("{}ridx-{}-{nonce}", std::env::var(MITTS_WRAPPER_SALT_ENV).unwrap_or_default(), std::process::id());
        let is_of_cargo = check.builder == IndexBuilder::Cargo;
        // Returns what the builder says when it fails without the cache, and the units Cargo names.
        let run_once = |args: &[String], cached: bool| {
            let mut cmd = Command::new(check.builder.program());
            cmd.current_dir(check.work_dir).args(args).args(super::low_memory::job_args()).args(is_of_cargo.then_some(NAME_UNITS));
            cmd.env_remove(MITTS_WRAPPER_CACHE_ENV).envs(check.envs.iter().map(|(name, value)| (name, value))).env("RIDX_OUT_DIR", &scratch);
            cmd.envs(Notes::env_behind_features(check.envs));
            if cached {
                cmd.env(MITTS_WRAPPER_CACHE_ENV, "1");
                cmd.env(MITTS_WRAPPER_SALT_ENV, &salt);
            }
            super::kept_files::tell_given(&mut cmd);
            cmd.output()
        };
        let run = |args: &[String], cached: bool| -> (String, Units) {
            // Mitts rejects a command line with an option it does not know (see `check`).
            let is_rejected = |output: &Output| check.builder == IndexBuilder::Mitts && output.status.code() == Some(2);
            let output = run_once(args, cached).and_then(|output| if is_rejected(&output) { run_once(&without_keep_going(args), cached) } else { Ok(output) });
            let output = match output {
                Ok(output) => output,
                Err(e) => {
                    eprintln!("  warning: could not run check of required-feature targets: {e}");
                    return Default::default();
                }
            };
            let units = is_of_cargo.then(|| Units::read(&output.stdout)).flatten().unwrap_or_default();
            if output.status.success() || cached {
                return (String::new(), units);
            }
            eprintln!("  warning: check of required-feature targets failed ({}): {}", output.status, args.join(" "));
            (String::from_utf8_lossy(&output.stderr).into_owned(), units)
        };
        let args_for = |targets: &[SkippedTarget]| {
            let with_option = |args: Vec<String>| args.into_iter().chain(check.any_rust_version()).collect::<Vec<_>>();
            check_args(targets, manifest_path, &self.features).into_iter().map(with_option).collect::<Vec<_>>()
        };
        // The feature sets share nearly all their dependencies, and only the targets' own shards are kept: Mitts may
        // serve the rest from its cache. A cached unit does not run the driver, so a target whose own unit was cached
        // gets no shard; it is checked again without the cache.
        if check.builder == IndexBuilder::Mitts {
            args_for(&self.targets).iter().for_each(|args| drop(run(args, true)));
        }
        let missing = self.missing_in(&scratch, SystemTime::UNIX_EPOCH);
        // Its library is compiled again too, under another name when Mitts names units by their content.
        let is_new = |record: &Value| object_of(record).is_some_and(|shard| shard.starts_with(&scratch));
        for record in pick_sidecars(&scratch, |record| is_new(record) && missing.targets.iter().any(|t| t.has_library(record))) {
            let _ = fs::remove_file(record);
        }
        let began = SystemTime::now();
        let run_all = || {
            let (mut messages, mut units) = (String::new(), Units::default());
            for (said, named) in args_for(&missing.targets).iter().map(|args| run(args, false)) {
                messages.push_str(&said);
                units.extend(named);
            }
            (messages, units)
        };
        let (mut messages, mut units) = run_all();
        let mut lost = self.lost(&units, &scratch, variant_out_dir, taken);
        let dependencies = self.lost_dependencies(&units, &scratch, variant_out_dir);
        lost.extend(dependencies.values().cloned());
        if !lost.is_empty() {
            units.forget(&lost);
            (messages, units) = run_all();
            // Those that were compiled again, and have none. Another one may not have come to it.
            let is_unrecorded = |(name, hash): &(String, String)| units.has(hash) && !scratch.join(".deps").join(format!("{name}.json")).is_file();
            extra_dependencies::note_unrecorded(variant_out_dir, dependencies.into_iter().filter(is_unrecorded).map(|(name, _)| name));
        }
        self.take_back(&units, &scratch, taken);

        // Of the workspace libraries compiled again with the extra features only a program's own joins the variant: all of
        // them would duplicate every library per feature set. What the feature adds to that library is in no other unit. A
        // program that asks for a feature of another package has a library with the features the index has it with.
        let (libraries, dependencies) = extra_libraries::made_in(&scratch);
        let beside = extra_libraries::all(variant_out_dir, &libraries);
        adopt(&pick_sidecars(&scratch, |record| is_new(record) && self.have_library(record)), variant_out_dir, &beside);
        adopt(&pick_sidecars(&scratch, is_own), variant_out_dir, &beside);
        // One that did not build has its last index, which names the libraries as the run of Mitts before did.
        adopt(&pick_sidecars(variant_out_dir, |record| kept_from_elsewhere(record) && self.have_library(record)), variant_out_dir, &beside);
        adopt(&pick_sidecars(variant_out_dir, |record| kept_from_elsewhere(record) && is_own(record)), variant_out_dir, &beside);
        let missing = self.missing_in(&scratch, SystemTime::UNIX_EPOCH);
        let _ = fs::remove_dir_all(&scratch);
        let found = units.found_compiled().map(|(hash, record)| name_of(hash, record)).collect();
        Compiled { missing, libraries, dependencies, found, messages, began }
    }

    /// The dependencies among `units` that Cargo found compiled, by name, when these targets use one that no record tells of: the variant
    /// that had it went, or it was compiled for a ridx that kept none. All that no record tells of, as only a record says what a crate uses.
    fn lost_dependencies(&self, units: &Units, scratch: &Path, variant_out_dir: &Path) -> HashMap<String, String> {
        if std::env::var_os("RIDX_NO_DEPS").is_some() {
            return HashMap::new();
        }
        let is_one = |record: &Value| !is_of(record, &self.members) && record["target_kind"] != "custom-build";
        let mut lost: HashMap<String, String> =
            units.found_compiled().filter(|(_, record)| is_one(record)).map(|(hash, record)| (name_of(hash, record), hash.to_string())).collect();
        let unrecorded = extra_dependencies::unrecorded(&extra_libraries::variants(variant_out_dir));
        lost.retain(|name, _| !unrecorded.contains(name));
        if lost.is_empty() {
            return lost;
        }
        // The records of the other variants were linked here.
        let dirs = [scratch.join(".deps"), scratch.join(EXTRA_DIR).join(".deps")];
        let library = |name: &str| dirs.iter().find_map(|dir| read_record(&dir.join(format!("{name}.json")))).filter(|record| record["is_dependency"] != true);
        let recorded = |name: &str| extra_dependencies::recorded(&dirs, name).or_else(|| library(name));
        let records = [scratch, variant_out_dir].into_iter().flat_map(|dir| sidecars(&dir.join(".deps"), SystemTime::UNIX_EPOCH)).map(|(_, record, _)| record);
        let mut queue: Vec<String> = records.filter(|record| self.have_one(record)).flat_map(|user| used_by(&user)).collect();
        let (mut seen, mut is_one_lost) = (HashSet::new(), false);
        while let Some(name) = queue.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            match recorded(&name) {
                // What the index has for all has there what it uses.
                Some(record) if !is_guest(&record) && variant_out_dir.join(".deps").join(format!("{name}.json")).is_file() => {}
                Some(record) => queue.extend(used_by(&record)),
                None => is_one_lost |= lost.contains_key(&name),
            }
        }
        lost.retain(|name, _| is_one_lost && recorded(name).is_none());
        lost
    }

    /// Those of `units` that Cargo found compiled and that no record tells of: one of these targets, the library of a program
    /// among them, whose index is needed, or another library. The variant that had it went. One that did not compile the last
    /// time has the index of before, which can be of another text of the crates it uses.
    fn lost(&self, units: &Units, scratch: &Path, variant_out_dir: &Path, taken: &HashMap<PathBuf, PathBuf>) -> Vec<String> {
        let is_lost = |hash: &str, record: &Value| {
            let (name, is_needed) = (name_of(hash, record), self.have_one(record));
            let paths = [scratch, variant_out_dir].map(|dir| dir.join(".deps").join(format!("{name}.json")));
            let in_index = || paths.iter().any(|path| read_record(path).is_some_and(|record| is_on_disk(&record) && (!kept_from_elsewhere(&record) || taken.contains_key(path))));
            (is_needed || record["target_kind"] == "lib") && is_of(record, &self.members) && !in_index() && (is_needed || !extra_libraries::is_recorded(variant_out_dir, &name))
        };
        units.found_compiled().filter(|(hash, record)| is_lost(hash, record)).map(|(hash, _)| hash.to_string()).collect()
    }

    /// Those of `units` that Cargo found compiled are as the records of them say that were `taken` from another variant.
    fn take_back(&self, units: &Units, scratch: &Path, taken: &HashMap<PathBuf, PathBuf>) {
        let found: HashSet<&str> = units.found_compiled().map(|(hash, _)| hash).collect();
        let is_found = |record: &Value| hash_of(record).is_some_and(|hash| found.contains(hash.as_str()));
        for path in taken.keys() {
            let record = read_record(path).filter(|record| kept_from_elsewhere(record) && self.have_one(record) && is_found(record) && is_on_disk(record));
            let Some(mut record) = record else { continue };
            record.as_object_mut().map(|record| record.remove("kept_from"));
            rewrite(path, &record);
            let there = scratch.join(".deps").join(path.file_name().unwrap_or_default());
            if !there.exists() {
                rewrite(&there, &record);
            }
        }
    }

    /// Whether `record` is of one of them, or of the library that a program among them has.
    fn have_one(&self, record: &Value) -> bool {
        self.unit_of(record).is_some_and(|unit| self.have(&unit))
    }

    /// The packages of the workspace whose errors kept these targets from compiling, by what the builder says in `messages`:
    /// the directory of each, and whether its library has the errors.
    fn failed(&self, messages: &str) -> Vec<(PathBuf, bool)> {
        let failed = |line: &str| {
            // error: could not compile `tool` (lib) due to 1 previous error
            let (package, unit) = line.split_once("could not compile `")?.1.split_once('`')?;
            let library = unit.trim_start().starts_with("(lib)");
            let of_these = library || self.targets.iter().any(|t| t.package == package);
            Some((self.members.get(package).filter(|_| of_these)?.clone(), library))
        };
        messages.lines().filter_map(failed).collect()
    }
}

/// The name of the unit that Cargo gave `hash`, of which `record` says the crate: that of its record and its shard.
fn name_of(hash: &str, record: &Value) -> String {
    format!("{}-{hash}", record["name"].as_str().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::required_features::SkippedTarget;

    #[test]
    fn test_which_packages_did_not_compile() {
        let members = ["app", "dep", "other"].map(|name| (name.to_string(), Path::new("/w").join(name))).into();
        let targets = vec![SkippedTarget { package: "app".into(), ..SkippedTarget::default() }];
        let left_out = SkippedTargets { targets, members, ..SkippedTargets::default() };
        let messages = "error[E0425]: cannot find function `x` in this scope\n\
            error: could not compile `dep` (lib) due to 1 previous error; 2 warnings emitted\n\
            error: could not compile `app` (bin \"ui\") due to 1 previous error\n\
            error: could not compile `other` (bin \"tool\") due to 3 previous errors\n\
            error: could not compile `gtk-sys` (lib) due to 2 previous errors\n";
        assert_eq!(left_out.failed(messages), [("/w/dep".into(), true), ("/w/app".into(), false)]);
    }
}
