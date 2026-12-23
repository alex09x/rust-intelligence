/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a variant keeps after a check: the units it rebuilt replace their earlier shards and sidecars, and, when the
//! check failed or leaves the target out, a unit it did not rebuild keeps its last good ones (set aside in `.stale` before
//! or after it, or those of the variant active before). A unit is a sidecar's crate name, target kind and source root, so
//! a package's lib and bin, or two versions of one dependency, never stand in for each other.

use super::replace_file::is_sidecar;
use super::required_features::SkippedTargets;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The subdirectory of a variant holding, during a run, the sidecars of the units that run rebuilds.
pub(crate) const STALE_DIR: &str = ".stale";

/// The run of `ridx index` that named the unit of a sidecar. Mitts names a unit after what it is compiled against, and can
/// name it otherwise in the next run; a unit of Cargo has one name, and its sidecar says no run.
pub(super) fn run_of(sidecar: &Value) -> Option<&str> {
    sidecar["run"].as_str()
}

/// The paths of the sidecars in the variant `dir` that `picks` takes.
pub(super) fn pick_sidecars(dir: &Path, mut picks: impl FnMut(&Value) -> bool) -> Vec<PathBuf> {
    let paths = fs::read_dir(dir.join(".deps")).into_iter().flatten().flatten().map(|e| e.path());
    paths.filter(|p| is_sidecar(p) && fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).is_some_and(|j| picks(&j))).collect()
}

/// Moves `sidecars` of the variant `dir` aside to [`STALE_DIR`], not away: a crate that did not build takes them back
/// ([`settle_after_check`]) instead of dropping out of the index. Their shards stay in place until a rebuilt unit
/// supersedes them, so the manifest a running server reads keeps naming files that exist.
pub(super) fn set_aside(dir: &Path, sidecars: &[PathBuf]) {
    let stale = dir.join(STALE_DIR).join(".deps");
    let _ = fs::create_dir_all(&stale);
    for sidecar in sidecars {
        if fs::rename(sidecar, stale.join(sidecar.file_name().unwrap_or_default())).is_err() {
            let _ = fs::remove_file(sidecar);
        }
    }
}

/// The name of a crate, the kind of its target and the directory of its package.
pub(super) type Unit = (String, String, String);

/// The unit a sidecar describes.
pub(super) fn unit_of(j: &Value) -> Option<Unit> {
    Some((j["name"].as_str()?.to_string(), j["target_kind"].as_str().unwrap_or_default().to_string(), j["source_root"].as_str().unwrap_or_default().to_string()))
}

pub(super) fn object_of(j: &Value) -> Option<PathBuf> {
    j["object_path"].as_str().map(PathBuf::from)
}

/// A sidecar: path, contents, and whether written since a check started.
type Sidecar = (PathBuf, Value, bool);

/// The sidecars of `deps`, with whether each was written at or after `started`.
pub(super) fn sidecars(deps: &Path, started: SystemTime) -> Vec<Sidecar> {
    let mut out: Vec<Sidecar> = fs::read_dir(deps)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| {
            let j = serde_json::from_slice::<Value>(&fs::read(&p).ok()?).ok()?;
            let fresh = fs::metadata(&p).and_then(|m| m.modified()).is_ok_and(|t| t >= started);
            Some((p, j, fresh))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn kept_from_elsewhere(j: &Value) -> bool {
    j.get("kept_from").is_some()
}

/// The object each unit rebuilt since the check started now has. A unit kept from another configuration was not rebuilt,
/// even when this run seeded its sidecar again after the check started.
pub(super) fn rebuilt(sidecars: &[Sidecar]) -> HashMap<Unit, PathBuf> {
    sidecars.iter().filter(|s| s.2 && !kept_from_elsewhere(&s.1)).filter_map(|(_, j, _)| Some((unit_of(j)?, object_of(j)?))).collect()
}

/// Settles `dir` after a check that started at `started`: superseded units go. When it failed (`!ok`), the units it did not
/// rebuild come back from `stale` (the sidecars set aside), else from `previous`, and those of the targets it leaves out
/// do whether it failed or not.
pub(super) fn settle_after_check(dir: &Path, started: SystemTime, ok: bool, left_out: &SkippedTargets, stale: &Path, previous: Option<&Path>) {
    let deps = dir.join(".deps");
    let current = sidecars(&deps, started);
    let rebuilt = rebuilt(&current);
    let mut dropped_objects = Vec::new();
    // A sidecar of a rebuilt unit pointing elsewhere is superseded, with its shard: an older one, or one kept from
    // another configuration whatever its age. A kept one stayed beside the rebuilt unit, and the fast path, finding it
    // among the dependents of a shared crate, sent each edit of that crate to Cargo, which left it again.
    for (path, j, fresh) in &current {
        let (Some(unit), Some(obj)) = (unit_of(j), object_of(j)) else { continue };
        if (!fresh || kept_from_elsewhere(j)) && rebuilt.get(&unit).is_some_and(|now| *now != obj) {
            let _ = fs::remove_file(path);
            dropped_objects.push(obj);
        }
    }
    let mut kept: HashSet<Unit> = current.iter().filter(|s| s.0.exists()).filter_map(|s| unit_of(&s.1)).collect();
    let missed = |unit: &Unit| !ok || left_out.have(unit);
    for (path, mut j, _) in sidecars(&stale.join(".deps"), started) {
        let (Some(unit), Some(obj)) = (unit_of(&j), object_of(&j)) else { continue };
        let back = deps.join(path.file_name().unwrap_or_default());
        if !missed(&unit) || rebuilt.contains_key(&unit) || !obj.is_file() || back.exists() {
            if rebuilt.get(&unit) != Some(&obj) {
                dropped_objects.push(obj);
            }
            continue;
        }
        // The check of its own that comes next replaces it. If that fails, the fast path leaves it as it is.
        if left_out.have(&unit) {
            keep(&mut j, dir);
            let _ = super::replace_file::write_replacing(&path, j.to_string().as_bytes());
        }
        if fs::rename(&path, &back).is_ok() {
            kept.insert(unit);
        }
    }
    if let Some(prev) = previous {
        adopt_previous(dir, prev, |unit| missed(unit) && !kept.contains(unit));
    }
    // A shard of this variant that no sidecar names any more goes (a dependency's object stays in the shared cache).
    let named: HashSet<PathBuf> = sidecars(&deps, started).iter().filter_map(|s| object_of(&s.1)).collect();
    for obj in dropped_objects {
        if obj.parent() == Some(dir) && !named.contains(&obj) {
            let _ = fs::remove_file(obj);
        }
    }
}

/// Says in the sidecar `j` that its unit keeps the index the variant `from` has: the fast path does not compile it.
fn keep(j: &mut Value, from: &Path) {
    j["kept_from"] = serde_json::json!(from.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
}

/// The units of `prev` that `dir` `wants`, with their sidecars: a shard of `prev` is copied into `dir`, a dependency's
/// sidecar names its object in the shared cache as it is.
fn adopt_previous(dir: &Path, prev: &Path, wants: impl Fn(&Unit) -> bool) {
    let deps = dir.join(".deps");
    let _ = fs::create_dir_all(&deps);
    for (path, mut j, _) in sidecars(&prev.join(".deps"), SystemTime::UNIX_EPOCH) {
        let (Some(unit), Some(obj)) = (unit_of(&j), object_of(&j)) else { continue };
        let to = deps.join(path.file_name().unwrap_or_default());
        if !wants(&unit) || !obj.is_file() || to.exists() {
            continue;
        }
        if obj.parent() == Some(prev) {
            let Some(name) = obj.file_name() else { continue };
            let copy = dir.join(name);
            if !copy.is_file() && super::replace_file::copy_replacing(&obj, &copy).is_err() {
                continue;
            }
            j["object_path"] = serde_json::json!(copy.display().to_string());
        }
        // A workspace unit's compiler arguments are of the configuration `prev` was built with (a dependency added since
        // has no `--extern` there).
        if !j["is_dependency"].as_bool().unwrap_or(false) {
            keep(&mut j, prev);
        }
        if let Ok(b) = serde_json::to_vec(&j) {
            let _ = super::replace_file::write_replacing(&to, &b);
        }
    }
}
