/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The units of a check, as Cargo names them. A name is made of all that a unit is compiled with: after `cargo update`, or
//! with a dependency more or another profile, a crate has another one, and so has each crate that uses it. An index took
//! these crates over from the last configuration and got them once more from the check. It held both then, and every save
//! compiled both, the older one against the libraries of before, with errors that were in no text. Cargo names the units it
//! finds compiled too, so one that it does not name is of another configuration.

use super::direct::args::recorded_out_dir;
use super::direct::libraries::file_stem;
use super::extra_libraries::args_of;
use super::feature_seed::is_fingerprint_of;
use super::last_good::{kept_from_elsewhere, run_of, sidecars, unit_of, STALE_DIR};
use ridx_format::classify_target;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Has a check name its units on stdout. What the compiler says goes to stderr, and looks there as it does without.
pub(super) const NAME_UNITS: &str = "--message-format=json-render-diagnostics,json-diagnostic-rendered-ansi";

/// A unit that Cargo named.
#[derive(Debug)]
struct Named {
    /// What the record of the driver says of it too.
    record: Value,
    /// The first file it is compiled into.
    file: PathBuf,
    /// Whether Cargo found it compiled, and did not run the driver.
    is_fresh: bool,
}

/// The units Cargo named.
#[derive(Debug, Default)]
pub(super) struct Units {
    /// Each by the hash in its name.
    named: HashMap<String, Named>,
    /// The ids of the packages whose build script did not run to its end.
    failed_scripts: HashSet<String>,
}

impl Units {
    /// Those in the messages of a check; `None` when Cargo gave up before it compiled anything.
    pub(super) fn read(stdout: &[u8]) -> Option<Self> {
        let messages = stdout.split(|byte| *byte == b'\n').filter_map(|line| serde_json::from_slice::<Value>(line).ok());
        let (mut units, mut ran, mut is_whole) = (Self::default(), HashSet::new(), false);
        for message in messages {
            let package = message["package_id"].as_str().map(str::to_string);
            match message["reason"].as_str() {
                Some("compiler-artifact") => {
                    units.failed_scripts.extend(package.filter(|_| message["target"]["kind"][0] == "custom-build"));
                    units.named.extend(named(&message));
                }
                Some("build-script-executed") => ran.extend(package),
                Some("build-finished") => is_whole = true,
                _ => {}
            }
        }
        units.failed_scripts.retain(|package| !ran.contains(package));
        is_whole.then_some(units)
    }

    /// Adds the units of another check.
    pub(super) fn extend(&mut self, other: Self) {
        self.named.extend(other.named);
        self.failed_scripts.extend(other.failed_scripts);
    }

    /// The ids of the packages whose build script was compiled and did not run to its end.
    pub(super) fn failed_scripts(&self) -> &HashSet<String> {
        &self.failed_scripts
    }

    /// Whether the unit of `record` is one of them.
    pub(super) fn have(&self, record: &Value) -> bool {
        match hash_of(record) {
            Some(hash) => self.named.contains_key(&hash),
            // A build script that the fast path compiled. Its record has one name in all configurations.
            None => run_of(record).is_none() && self.named.values().any(|named| ["target_kind", "name", "source_root"].iter().all(|field| named.record[field] == record[field])),
        }
    }

    /// Whether Cargo named the unit with `hash`: it found it compiled, or compiled it.
    pub(super) fn has(&self, hash: &str) -> bool {
        self.named.contains_key(hash)
    }

    /// Those that Cargo found compiled: the hash of each, and what its record would say of it.
    pub(super) fn found_compiled(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.named.iter().filter(|(_, named)| named.is_fresh).map(|(hash, named)| (hash.as_str(), &named.record))
    }

    /// The units that Cargo found compiled and that the driver has to see again for the index in `dir`: those of the packages
    /// in `members` that it has only from another configuration (the variant that had them went), or if it needs `all`, each that it
    /// has no record of, those of `dependencies` only when it has these. Of a build script there is one only in the workspace.
    pub(super) fn lost_in(&self, dir: &Path, members: &BTreeMap<String, PathBuf>, all: bool, dependencies: bool) -> Vec<String> {
        let (mut here, mut elsewhere) = (HashSet::new(), HashSet::new());
        for (deps, is_index) in [(dir.join(".deps"), true), (dir.join(STALE_DIR).join(".deps"), false)] {
            for (_, record, _) in sidecars(&deps, SystemTime::UNIX_EPOCH) {
                if is_index && self.have(&record) && !kept_from_elsewhere(&record) {
                    here.extend(hash_of(&record));
                } else {
                    elsewhere.extend(unit_of(&record));
                }
            }
        }
        let is_needed = |record: &Value| match is_of(record, members) {
            true => all || unit_of(record).is_some_and(|unit| elsewhere.contains(&unit)),
            false => all && dependencies && record["target_kind"] != "custom-build",
        };
        let is_lost = |hash: &str, record: &Value| !here.contains(hash) && is_needed(record);
        self.found_compiled().filter(|(hash, record)| is_lost(hash, record)).map(|(hash, _)| hash.to_string()).collect()
    }

    /// Has Cargo compile the units `hashes` again: it finds one compiled by its fingerprint.
    pub(super) fn forget(&self, hashes: &[String]) {
        let mut before = HashSet::new();
        for (hash, named) in hashes.iter().filter_map(|hash| self.named.get_key_value(hash)) {
            // In `build/<package>/<hash>/out`. Before Cargo 1.100 in `deps`, `examples` or `build/<package>-<hash>`.
            for dir in named.file.ancestors().skip(1).take(3) {
                if dir.file_name() == Some(OsStr::new(hash)) {
                    let _ = fs::remove_dir_all(dir.join("fingerprint"));
                }
                before.insert(dir.join(".fingerprint"));
            }
        }
        for entry in before.iter().filter_map(|dir| fs::read_dir(dir).ok()).flatten().flatten() {
            if entry.file_name().to_str().and_then(|name| name.rsplit('-').next()).is_some_and(|hash| hashes.iter().any(|gone| gone == hash)) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

/// Whether the unit of `record` is of one of the packages in `members`.
pub(super) fn is_of(record: &Value, members: &BTreeMap<String, PathBuf>) -> bool {
    record["source_root"].as_str().is_some_and(|root| members.values().any(|member| member == Path::new(root)))
}

/// The unit of a `compiler-artifact` message, and the hash in its name.
fn named(message: &Value) -> Option<(String, Named)> {
    let (target, file) = (&message["target"], PathBuf::from(message["filenames"][0].as_str()?));
    let options = Vec::from_iter((message["profile"]["test"] == true).then(|| "--test".to_string()));
    let record = json!({
        "name": target["name"].as_str()?.replace('-', "_"),
        "target_kind": classify_target(target["kind"][0].as_str(), &options).as_str(),
        "source_root": Path::new(message["manifest_path"].as_str()?).parent()?.display().to_string(),
        "enabled_features": message["features"],
        "compiler_args": [target["src_path"]],
    });
    let hash = hash_in(&file)?.to_string();
    Some((hash, Named { record, file, is_fresh: message["fresh"] == true }))
}

/// The hash in the name of the unit of `record`. One of Mitts has another kind of name.
pub(super) fn hash_of(record: &Value) -> Option<String> {
    let krate = record["name"].as_str().filter(|_| run_of(record).is_none())?;
    let args = args_of(record);
    hash_in(&recorded_out_dir(&args).unwrap_or(Path::new("")).join(file_stem(krate, &args))).map(str::to_string)
}

/// The hash in the name of a file that Cargo compiled, else in that of its directory: `deps/libmid-<hash>.rmeta`, but
/// `build/app-<hash>/build-script-build`, and with Cargo 1.100 `build/app/<hash>/out/build_script_build`.
fn hash_in(file: &Path) -> Option<&str> {
    let dir = file.parent()?;
    let dir = if dir.ends_with("out") { dir.parent()? } else { dir };
    [file.file_stem(), dir.file_name()].into_iter().flatten().find_map(|name| name.to_str()?.rsplit('-').next().filter(|hash| is_fingerprint_of(hash, "")))
}

#[cfg(test)]
#[path = "cargo_units_tests.rs"]
mod tests;
