/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Compilation units behind the sidecars of `.deps`. The driver writes a unit's sidecar under up to three names
//! (`name-<extra-filename>.json`, `name_<stable crate id>.json`, and `name.json` for the first unit of that name), all
//! naming the same `object_path`; the fast path compiles each unit once and keeps all its names current.

use super::WorkspaceCrateEntry;
use crate::indexer::extra_libraries;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The dependency shards, the workspace units and the other sidecars of each.
type Units = (Vec<ridx_format::DependencyShardInfo>, Vec<WorkspaceCrateEntry>, HashMap<String, Vec<PathBuf>>);

/// What the fast path compiles: the units of the index in `variant_out_dir` (see [`read_units`]), and the libraries beside
/// it that only targets behind features use.
pub(super) fn read_all(variant_out_dir: &Path, work_dir: &Path) -> Option<Units> {
    let (dep_shards, mut units, aliases) = read_units(&variant_out_dir.join(".deps"), work_dir)?;
    let beside = extra_libraries::dir(variant_out_dir);
    if beside.is_dir() {
        let indexed: HashSet<String> = units.iter().map(|unit| unit.0.clone()).collect();
        units.extend(read_units(&beside, work_dir)?.1.into_iter().filter(|unit| !indexed.contains(&unit.0)));
    }
    Some((dep_shards, units, aliases))
}

/// The dependency shards and the workspace units the sidecars of `deps_dir` describe (see [`group_by_unit`]); `None`
/// when one cannot be read, or a workspace sidecar records no compiler arguments.
pub(super) fn read_units(deps_dir: &Path, work_dir: &Path) -> Option<Units> {
    // Each under its names has one entry in the manifest.
    let mut dep_shards = BTreeMap::new();
    let mut sidecars: Vec<(WorkspaceCrateEntry, Option<String>)> = Vec::new();
    let mut without_own_sources = HashSet::new();
    for entry in fs::read_dir(deps_dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let val: serde_json::Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
        if val.get("is_dependency").and_then(|v| v.as_bool()).unwrap_or(false) {
            if let Ok(info) = serde_json::from_value::<ridx_format::DependencyShardInfo>(val) {
                dep_shards.insert((info.name.clone(), info.unit_key.clone()), info);
            }
            continue;
        }
        let crate_name = val.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let args: Vec<String> =
            val.get("compiler_args").and_then(|v| v.as_array()).map(|arr| arr.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        if args.is_empty() {
            eprintln!("[ridx-direct] fallback to Cargo: compiler args missing for crate '{crate_name}'");
            return None;
        }
        if !val.get("own_sources").is_some_and(|v| v.is_array()) {
            without_own_sources.insert(path.clone());
        }
        let file_hashes: HashMap<String, u64> =
            val.get("file_hashes").and_then(|v| v.as_object()).map(|obj| obj.iter().filter_map(|(k, v)| v.as_u64().map(|h| (k.clone(), h))).collect()).unwrap_or_default();
        let file_hashes = own_file_hashes(file_hashes, val.get("own_sources"), work_dir);
        let mut env_vars: HashMap<String, String> =
            val.get("env").and_then(|v| v.as_object()).map(|obj| obj.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default();
        // Compiled again here, the unit still has the name that run of Mitts gave it, and its new sidecar says so.
        env_vars.extend(crate::indexer::last_good::run_of(&val).map(|run| (ridx_format::KEEP_RUN_ENV.to_string(), run.to_string())));
        let object = val.get("object_path").and_then(|v| v.as_str()).map(str::to_string);
        let target_id = path.file_stem().and_then(|s| s.to_str()).unwrap_or(&crate_name).to_string();
        sidecars.push(((target_id, crate_name, args, env_vars, file_hashes, path), object));
    }
    // On BTCR an edit of one file compiled 53 sidecars, each of the ~20 units two or three times over.
    let (units, aliases) = group_by_unit(sidecars);
    let dep_shards = dep_shards.into_values().collect();
    // A unit an older driver indexed listed none of the crate's sources: what it read is not known, and Cargo indexes it
    // again (see `feature_seed::sidecar_matches_node`). A bare `name.json` such a driver left beside a current unit's
    // sidecar is only an alias of it (review of PR #24).
    if let Some(old) = units.iter().find(|u| without_own_sources.contains(&u.5)) {
        eprintln!("[ridx-direct] fallback to Cargo: '{}' was indexed by an older driver, which listed none of its sources", old.1);
        return None;
    }
    Some((dep_shards, units, aliases))
}

/// One entry per unit, and the other sidecars naming it, by the unit's target id. The unit is described by the sidecar
/// named after its object (`name-<extra>.json` for `name-<extra>.ridx`), the one the driver always rewrites; the bare
/// `name.json` is written only once and goes stale after a direct rebuild. Entries without an object stay apart.
pub(super) fn group_by_unit(entries: Vec<(WorkspaceCrateEntry, Option<String>)>) -> (Vec<WorkspaceCrateEntry>, HashMap<String, Vec<PathBuf>>) {
    let mut by_object: BTreeMap<String, Vec<WorkspaceCrateEntry>> = BTreeMap::new();
    let mut units = Vec::new();
    for (entry, object) in entries {
        match object {
            Some(o) => by_object.entry(o).or_default().push(entry),
            None => units.push(entry),
        }
    }
    let mut aliases = HashMap::new();
    for (object, mut group) in by_object {
        let object_stem = Path::new(&object).file_stem().map(|s| s.to_string_lossy().to_string());
        // Without the sidecar named after the object, the bare `name.json` (the one the driver never rewrites) is the
        // last choice (review of 3690a98d: by path it sorted first, and its stale text was copied over the rest).
        group.sort_by(|a, b| (a.0 == a.1, &a.5).cmp(&(b.0 == b.1, &b.5)));
        let primary = group.iter().position(|e| Some(&e.0) == object_stem.as_ref()).unwrap_or(0);
        let entry = group.remove(primary);
        aliases.insert(entry.0.clone(), group.into_iter().map(|e| e.5).collect());
        units.push(entry);
    }
    (units, aliases)
}

/// Copies the unit's freshly written sidecar over its other names, so none keeps the hashes of the text before.
pub(crate) fn refresh_aliases(primary: &Path, aliases: &[PathBuf]) {
    let Ok(bytes) = fs::read(primary) else { return };
    for alias in aliases {
        let tmp = alias.with_extension("json.tmp");
        if fs::write(&tmp, &bytes).is_ok() && fs::rename(&tmp, alias).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}

/// The raw and the normalized hash of a file's text. A file that is not UTF-8 (data `include_bytes!` reads) has its raw
/// one twice: the driver records its bytes' hash, and a `\r` put before a `\n` in it is a change (review of 49a03585).
pub(crate) fn source_hashes(bytes: &[u8]) -> (u64, u64) {
    let raw = ridx_format::fnv1a_64(bytes);
    (raw, if std::str::from_utf8(bytes).is_ok() { ridx_format::normalized_source_hash(bytes) } else { raw })
}

/// Stands for the hash of an own source its sidecar did not record (see [`own_file_hashes`]); no text has it.
pub(super) const UNRECORDED: u64 = 0;

/// Whether a text with the hashes `now` still has the hash recorded for it: the driver records the normalized hash of
/// the text it read (`normalized_source_hash`), older sidecars the raw one.
pub(crate) fn hash_matches(now: (u64, u64), recorded: u64) -> bool {
    recorded != UNRECORDED && (now.0 == recorded || now.1 == recorded)
}

/// Whether the last compile of the unit stopped on errors, as the driver says in its sidecar `record`.
pub(super) fn has_errors(record: &serde_json::Value) -> bool {
    record["generation"].as_str().is_some_and(|generation| generation.ends_with("-errors"))
}

/// Whether the sidecar at `sidecar` says that its unit keeps the index of another configuration, or of a text before (see
/// `last_good`).
pub(super) fn is_kept(sidecar: &Path) -> bool {
    read_record(sidecar).is_some_and(|record| crate::indexer::last_good::kept_from_elsewhere(&record))
}

/// The sidecar at `sidecar` as it is now.
pub(crate) fn read_record(sidecar: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&fs::read(sidecar).ok()?).ok()
}

/// The hashes of the unit's own sources in the sidecar `record` (see [`own_file_hashes`]).
pub(super) fn recorded_own_hashes(record: &serde_json::Value, work_dir: &Path) -> Option<HashMap<String, u64>> {
    let hashes = record.get("file_hashes")?.as_object()?.iter().filter_map(|(k, v)| v.as_u64().map(|h| (k.clone(), h))).collect();
    Some(own_file_hashes(hashes, record.get("own_sources"), work_dir))
}

/// The recorded hashes of the unit's own sources (`own_sources`, canonical paths): `file_hashes` also holds the files
/// of the workspace crates it imports, as they were when it was compiled, and a unit left out behind a dependency with
/// errors keeps those of the text before. A sidecar without `own_sources` (older drivers) keeps all.
///
/// An own source without a hash is a change ([`UNRECORDED`]): one that no longer exists, or one the driver did not hash.
/// Drivers up to 0.3.22 hashed only the files under the package's directory, and the index of a file a crate includes from
/// elsewhere by `#[path]` stayed as it was through every edit.
pub(super) fn own_file_hashes(file_hashes: HashMap<String, u64>, own_sources: Option<&serde_json::Value>, work_dir: &Path) -> HashMap<String, u64> {
    let own: HashSet<&str> = own_sources.and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str()).collect();
    if own.is_empty() {
        return file_hashes;
    }
    let mut hashed = HashSet::new();
    let mut kept: HashMap<String, u64> = file_hashes
        .into_iter()
        .filter(|(file, _)| match work_dir.join(file).canonicalize() {
            Ok(canon) => {
                let canon = canon.to_string_lossy().to_string();
                let is_own = own.contains(canon.as_str());
                hashed.insert(canon);
                is_own
            }
            // A source rustc is given by its full path is hashed under the path from its package too (`src/lib.rs` of a
            // package beside the workspace), which leads nowhere from the root: each run had such a package for changed.
            Err(_) => false,
        })
        .collect();
    for file in own.into_iter().filter(|f| !hashed.contains(*f)) {
        kept.insert(file.to_string(), UNRECORDED);
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each save in a workspace with a dependency beside it went to Cargo.
    #[test]
    fn test_a_package_beside_the_workspace_is_unchanged_until_a_source_of_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (root, lib) = (dir.join("ws"), dir.join("beside/src/lib.rs"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(lib.parent().unwrap()).unwrap();
        fs::write(&lib, "pub fn a() {}\n").unwrap();
        let lib = lib.display().to_string();
        let own = serde_json::json!([lib]);
        let hashes = || own_file_hashes(HashMap::from([(lib.clone(), 7), ("src/lib.rs".to_string(), 7)]), Some(&own), &root);
        assert_eq!(hashes(), HashMap::from([(lib.clone(), 7)]));
        fs::remove_file(&lib).unwrap();
        assert_eq!(hashes(), HashMap::from([(lib.clone(), UNRECORDED)]), "a source that is gone is a change");
    }

    /// The next run of the builder tells the records of the last by their run, whoever compiled the unit since.
    #[test]
    fn test_a_unit_compiled_again_is_still_of_the_run_that_named_it() {
        let dir = tempfile::tempdir().unwrap();
        for (krate, run) in [("of_mitts", Some("1-2")), ("of_cargo", None)] {
            let record = serde_json::json!({ "name": krate, "compiler_args": ["rustc"], "own_sources": [], "run": run });
            fs::write(dir.path().join(format!("{krate}.json")), record.to_string()).unwrap();
        }
        let (_, units, _) = read_units(dir.path(), dir.path()).unwrap();
        let mut runs: Vec<_> = units.iter().map(|unit| (unit.1.as_str(), unit.3.get(ridx_format::KEEP_RUN_ENV).map(String::as_str))).collect();
        runs.sort();
        assert_eq!(runs, [("of_cargo", None), ("of_mitts", Some("1-2"))]);
    }
}
