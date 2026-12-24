/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a target behind features waits for when the builder could not compile it. The fast path has no unit for a target
//! that was never compiled, nor for a file only it has: the edit that mended its package was no change, and the target
//! stayed out of the index, with the code behind its feature, until something else ran the builder. A unit with its last
//! index was the reverse of that: its text stayed another one, and each save anywhere ran the builder.

use super::config::rs_files_of;
use super::coverage::canonical;
use super::units::{has_errors, read_record, UNRECORDED};
use crate::indexer::last_good::kept_from_elsewhere;
use crate::indexer::required_features::SkippedTarget;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The file in a variant that says it.
const WAITING: &str = "waiting.json";

/// The state in which the builder left the targets it could not compile.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Waiting {
    /// The directories of the packages with errors.
    packages: BTreeSet<PathBuf>,
    /// The files of these packages and of those of the targets.
    files: BTreeMap<PathBuf, Seen>,
}

/// A file as the builder saw it.
#[derive(Debug, Serialize, Deserialize)]
struct Seen {
    /// The hash of its text.
    hash: u64,
    /// Whether an edit can mend a package and is no change of a unit in the index.
    alone: bool,
}

impl Waiting {
    /// After a check that began at `since` and could not compile `targets`, because of the packages in `failed`: the
    /// directory of each, and whether its library has the errors. `records` are those of the index as it is now.
    pub(crate) fn new(targets: &[SkippedTarget], failed: &[(PathBuf, bool)], records: &[Value], since: SystemTime) -> Self {
        let (mut compiled, mut with_errors) = (HashSet::new(), HashSet::new());
        for record in records.iter().filter(|record| !kept_from_elsewhere(record)) {
            compiled.extend(record["own_sources"].as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from));
            with_errors.extend(record["source_root"].as_str().filter(|_| is_library_with_errors(record)).map(|root| canonical(Path::new(root))));
        }
        let failed: Vec<(PathBuf, bool)> = failed.iter().map(|(dir, library)| (canonical(dir), *library)).collect();
        // The edit of a library that is indexed with its errors is a change of that unit.
        let unseen = |dir: &PathBuf| failed.iter().any(|(with, library)| with == dir && !(*library && with_errors.contains(dir)));
        let hash = |file: &Path| {
            // Edited meanwhile, the compiler may have seen the text before.
            let edited = fs::metadata(file).and_then(|meta| meta.modified()).map_or(true, |at| at >= since);
            hash_of(file).filter(|_| !edited).unwrap_or(UNRECORDED)
        };
        let of_targets = targets.iter().map(|target| (canonical(&target.root), Some(target.src.clone())));
        let mut files: BTreeMap<PathBuf, Seen> = BTreeMap::new();
        for (dir, root) in of_targets.chain(failed.iter().map(|(dir, _)| (dir.clone(), None))) {
            for file in rs_files_of(&dir).into_iter().chain(root).filter(|file| file.is_file()).map(|file| canonical(&file)) {
                let alone = unseen(&dir) && !compiled.contains(&file);
                files.entry(file).or_insert_with_key(|file| Seen { hash: hash(file), alone }).alone |= alone;
            }
        }
        Self { packages: failed.into_iter().map(|(dir, _)| dir).collect(), files }
    }

    /// What the targets of the index in `variant_out_dir` wait for.
    pub(super) fn read(variant_out_dir: &Path) -> Self {
        fs::read(variant_out_dir.join(WAITING)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub(crate) fn write(&self, variant_out_dir: &Path) {
        let file = variant_out_dir.join(WAITING);
        let _ = match serde_json::to_vec(self) {
            Ok(bytes) if !self.files.is_empty() => fs::write(file, bytes),
            _ => fs::remove_file(file),
        };
    }

    /// A file that no unit has and that has another text now, which may be the one a target waits for.
    pub(super) fn changed(&self) -> Option<&Path> {
        self.files.iter().find(|(file, seen)| seen.alone && hash_of(file) != Some(seen.hash)).map(|(file, _)| file.as_path())
    }

    /// Whether the builder saw the text `file` has now. It did not compile it for a unit that has its last index.
    pub(super) fn saw(&self, file: &Path) -> bool {
        self.files.get(&canonical(file)).is_some_and(|seen| hash_of(file) == Some(seen.hash))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Whether a target waits for the unit of the package in `dir` to compile: a library that has errors by its record at
    /// `sidecar`, or whose text the compiler could not read when it saw it last (`is_unread`).
    pub(super) fn are_for(&self, dir: Option<&String>, sidecar: &Path, is_unread: bool) -> bool {
        !self.packages.is_empty()
            && dir.is_some_and(|dir| self.packages.contains(&canonical(Path::new(dir))))
            && read_record(sidecar).is_some_and(|record| is_library(&record) && (is_unread || has_errors(&record)))
    }
}

fn is_library(record: &Value) -> bool {
    record["target_kind"] == "lib"
}

/// Whether `record` is of a library that was indexed with its errors.
fn is_library_with_errors(record: &Value) -> bool {
    is_library(record) && has_errors(record)
}

fn hash_of(file: &Path) -> Option<u64> {
    fs::read(file).ok().map(|bytes| ridx_format::fnv1a_64(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn test_what_a_target_without_an_index_waits_for() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().canonicalize().unwrap();
        for file in ["app/src/lib.rs", "app/src/behind.rs", "app/tools/ui.rs", "broken/src/lib.rs", "broken/src/other.rs", "user/src/main.rs"] {
            fs::create_dir_all(ws.join(file).parent().unwrap()).unwrap();
            fs::write(ws.join(file), "").unwrap();
        }
        let record = |package: &str, kind: &str, own: &[&str], generation: &str| {
            let own: Vec<PathBuf> = own.iter().map(|file| ws.join(package).join(file)).collect();
            json!({ "source_root": ws.join(package), "target_kind": kind, "own_sources": own, "generation": generation })
        };
        // The library as `ui` has it was kept: it does not say what the compiler made of `behind.rs`.
        let mut kept = record("app", "lib", &["src/lib.rs", "src/behind.rs"], "1");
        kept["kept_from"] = "dev-0".into();
        let with_errors = record("broken", "lib", &["src/lib.rs"], "2-errors");
        let records = [record("app", "lib", &["src/lib.rs"], "1"), record("app", "test", &["src/lib.rs"], "1-errors"), kept, with_errors];
        let target = |package: &str, src: &str| SkippedTarget { root: ws.join(package), src: ws.join(package).join(src), ..SkippedTarget::default() };
        let targets = [target("app", "tools/ui.rs"), target("user", "src/main.rs")];
        let failed = [(ws.join("app"), true), (ws.join("broken"), true)];
        let of = |since: SystemTime| Waiting::new(&targets, &failed, &records, since);
        of(SystemTime::now() + Duration::from_secs(60)).write(&ws);

        let waiting = Waiting::read(&ws);
        let alone: Vec<&Path> = waiting.files.iter().filter(|(_, seen)| seen.alone).map(|(file, _)| file.strip_prefix(&ws).unwrap()).collect();
        assert_eq!(alone, [Path::new("app/src/behind.rs"), Path::new("app/tools/ui.rs")]);
        assert_eq!(waiting.files.len(), 6);
        let edited = |file: &str| {
            fs::write(ws.join(file), "// Edited.").unwrap();
            (waiting.saw(&ws.join(file)), waiting.changed().map(|file| file.strip_prefix(&ws).unwrap().to_path_buf()))
        };
        assert!(waiting.saw(&ws.join("app/src/../src/lib.rs")) && waiting.changed().is_none());
        assert_eq!(edited("app/src/lib.rs"), (false, None), "a unit has it");
        assert_eq!(edited("user/src/main.rs"), (false, None), "it did not get to be compiled");
        assert_eq!(edited("app/src/behind.rs"), (false, Some("app/src/behind.rs".into())));

        let sidecar = ws.join("unit.json");
        let waits_for = |package: &str, record: &Value| {
            fs::write(&sidecar, record.to_string()).unwrap();
            [false, true].map(|is_unread| waiting.are_for(Some(&ws.join(package).display().to_string()), &sidecar, is_unread))
        };
        assert_eq!((waits_for("broken", &records[3]), waits_for("broken", &records[0])), ([true; 2], [false, true]));
        assert_eq!((waits_for("broken", &records[1]), waits_for("user", &records[3])), ([false; 2], [false; 2]));

        // All were written while such a check ran.
        assert!(of(SystemTime::UNIX_EPOCH).changed().is_some());
        Waiting::default().write(&ws);
        assert!(Waiting::read(&ws).is_empty());
    }
}
