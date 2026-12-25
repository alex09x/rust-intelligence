/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether a check left every workspace target in the index, the condition of the fast path. A check that fails may:
//! the driver indexes a crate the compiler stops on as it is, and a crate left out behind it keeps its last index. With
//! Cargo's exit status as the condition, a workspace with a crate that never builds on the platform (one using a
//! Linux-only dependency, opened on macOS) sent every save through Cargo, 20 to 40 s each, where the fast path takes
//! about a second.

use super::unit_plan::{names_in, Key};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A unit `cargo check --workspace --all-targets` compiles: its package and target, the target's crate root, and whether
/// it is compiled as a test. `None` for a test or bench target, compiled with `--test` or, under `harness = false`,
/// without, which `cargo metadata` does not tell.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExpectedUnit {
    pub(crate) package: String,
    pub(crate) target: String,
    pub(crate) root: PathBuf,
    pub(crate) test: Option<bool>,
}

/// The units indexed for a target, by package, crate name and crate root (two packages may compile one file, review of
/// PR #24): how many were compiled without `--test` and how many with it.
pub(crate) type Indexed = HashMap<(String, String, PathBuf), (usize, usize)>;

/// The features and the target a check selects (`--features`, `--no-default-features`, `--all-features`, `--target`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Selection<'a> {
    pub(crate) features: Option<&'a str>,
    pub(crate) no_default: bool,
    pub(crate) all: bool,
    pub(crate) target: Option<&'a str>,
}

/// Whether each unit the check of `manifest_path`'s workspace compiles has a sidecar in `deps_dir`; the first ones
/// without are named. `false` when the targets or the sidecars cannot be read. A target of a package that cannot build
/// here (see [`blocked_packages`]; `stand_ins`, the crates that do not build on this platform) is not waited for, and the
/// packages whose libraries and binaries cannot are recorded in `record` (see [`NOT_BUILT_HERE`]). `behind_features` tells
/// the sidecar of a library that a target the check leaves out has with more features.
pub(crate) fn every_target_indexed(
    manifest_path: &Path,
    deps_dir: &Path,
    work_dir: &Path,
    selection: Selection,
    stand_ins: &[String],
    record: &Path,
    behind_features: impl Fn(&Value) -> bool,
) -> bool {
    let output = Command::new(crate::indexer::cargo::program()).args(["metadata", "--format-version", "1", "--no-deps", "--manifest-path"]).arg(manifest_path).output();
    let Some(metadata) = output.ok().filter(|o| o.status.success()).and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok()) else { return false };
    record_not_built_here(&metadata, stand_ins, record);
    let Some((_, units, _)) = super::units::read_units(deps_dir, work_dir) else { return false };
    let mut sidecars: Vec<(Key, bool, &[String], Value)> = Vec::new();
    for (_, name, args, env, _, sidecar) in &units {
        let (Some(root), Some(package)) = (crate_root(args, work_dir), env.get("CARGO_PKG_NAME")) else { continue };
        let side = fs::read(sidecar).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or_default();
        sidecars.push(((package.clone(), name.clone(), root), args.iter().any(|a| a == "--test"), args, side));
    }
    // Kept from another configuration behind a crate that did not build: an edit of a workspace crate its unit takes now,
    // absent from its `--extern`s, would not reach it on the fast path (review of PR #24). Such a unit is not counted.
    let names_all = |args: &[String], externs: &BTreeSet<String>| externs.iter().all(|e| args.iter().any(|a| a.starts_with(&format!("{e}="))));
    let missing: Vec<(String, String, bool)> = match super::unit_plan::plan(manifest_path, selection, &metadata) {
        Some(plan) => {
            let mut have: HashMap<&Key, usize> = HashMap::new();
            for (key, _, args, side) in &sidecars {
                let planned = plan.get(key);
                // One library more, it stood for the unit of its package's tests that was not compiled.
                if behind_features(side) && planned.is_some_and(|p| !p.features.contains(&names_in(&side["enabled_features"]))) {
                    continue;
                }
                if side.get("kept_from").is_none() || planned.is_none_or(|p| names_all(args, &p.externs)) {
                    *have.entry(key).or_default() += 1;
                }
            }
            plan.iter().filter(|(k, p)| have.get(k).copied().unwrap_or(0) < p.count).map(|((package, krate, _), _)| (package.clone(), krate.clone(), false)).collect()
        }
        None => {
            let mut indexed = Indexed::new();
            for ((package, krate, root), test, args, side) in &sidecars {
                if side.get("kept_from").is_some() && !names_its_workspace_dependencies(&metadata, package, side, args) {
                    continue;
                }
                let counts = indexed.entry((package.clone(), krate.clone(), root.clone())).or_default();
                if *test {
                    counts.1 += 1;
                } else {
                    counts.0 += 1;
                }
            }
            let expected = expected_units(&metadata, selection);
            missing_units(&expected, &indexed).into_iter().map(|u| (u.package.clone(), u.target.clone(), u.test == Some(true))).collect()
        }
    };
    let blocked = blocked_packages(&metadata, stand_ins);
    let (unbuildable, missing): (Vec<_>, Vec<_>) = missing.into_iter().partition(|(package, ..)| blocked.contains(package));
    let name = |(package, target, test): &(String, String, bool)| format!("`{target}` of {package}{}", if *test { " as a test" } else { "" });
    for unit in unbuildable.iter().take(3) {
        eprintln!("  Not built here : {}, which needs a crate that does not build on this platform", name(unit));
    }
    for unit in missing.iter().take(3) {
        eprintln!("  Not indexed    : {}", name(unit));
    }
    missing.is_empty()
}

/// The file beside the manifest that names the directories of the packages whose libraries and binaries cannot build
/// here, written by a check that left them out. The fast path does not send an edit of theirs to Cargo, which leaves
/// them out as well: an edit of a binary being written in such a package cost a whole `cargo check` (30 s) each save.
pub(crate) const NOT_BUILT_HERE: &str = "not_built_here.json";

/// The workspace packages that cannot build here: those depending on a crate in `stand_ins` (it did not build on this
/// platform, a Linux-only one on macOS, and its uses are unresolved), and those depending on them in turn. Cargo leaves
/// a target of theirs out on every check here, so one never indexed sent every save to Cargo for nothing.
pub(crate) fn blocked_packages(metadata: &Value, stand_ins: &[String]) -> HashSet<String> {
    blocked_by(metadata, stand_ins, true)
}

/// Records in `record` the directories of the packages whose libraries and binaries cannot build here: their normal
/// dependencies lead to a crate of `stand_ins` (one led there by a dev-dependency only still builds them).
fn record_not_built_here(metadata: &Value, stand_ins: &[String], record: &Path) {
    let blocked = blocked_by(metadata, stand_ins, false);
    let packages = metadata["packages"].as_array().map(Vec::as_slice).unwrap_or_default();
    let dirs: Vec<PathBuf> = packages
        .iter()
        .filter(|p| p["name"].as_str().is_some_and(|n| blocked.contains(n)))
        .filter_map(|p| Some(canonical(Path::new(p["manifest_path"].as_str()?).parent()?)))
        .collect();
    if !dirs.is_empty() {
        let _ = fs::write(record, serde_json::to_vec(&dirs).unwrap_or_default());
    }
}

/// The package directories `record` names (none without it).
pub(crate) fn not_built_here(record: &Path) -> Vec<PathBuf> {
    fs::read(record).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn blocked_by(metadata: &Value, stand_ins: &[String], dev: bool) -> HashSet<String> {
    let packages = metadata["packages"].as_array().map(Vec::as_slice).unwrap_or_default();
    let deps_of = |p: &Value| -> Vec<String> {
        let deps = p["dependencies"].as_array().into_iter().flatten();
        deps.filter(|d| d["kind"].is_null() || (dev && d["kind"] == "dev")).filter_map(|d| d["name"].as_str().map(str::to_string)).collect()
    };
    let name_of = |p: &Value| p["name"].as_str().unwrap_or_default().to_string();
    let mut blocked: HashSet<String> = packages.iter().filter(|p| deps_of(p).iter().any(|d| stand_ins.contains(&d.replace('-', "_")))).map(name_of).collect();
    loop {
        let more: Vec<String> = packages.iter().filter(|p| !blocked.contains(&name_of(p)) && deps_of(p).iter().any(|d| blocked.contains(d))).map(name_of).collect();
        if more.is_empty() {
            return blocked;
        }
        blocked.extend(more);
    }
}

/// Whether a unit's arguments name an `--extern` for each workspace crate its package depends on now (dev
/// dependencies for a test, an example or a bench; an optional or platform-specific dependency is not checked).
pub(crate) fn names_its_workspace_dependencies(metadata: &Value, package: &str, sidecar: &Value, args: &[String]) -> bool {
    let packages = metadata["packages"].as_array().map(Vec::as_slice).unwrap_or_default();
    let Some(pkg) = packages.iter().find(|p| p["name"] == package) else { return true };
    let dev = args.iter().any(|a| a == "--test") || matches!(sidecar["target_kind"].as_str(), Some("test" | "bench" | "example"));
    fn lib_of(dep: &Value) -> Option<&str> {
        let not_lib = |k: &Value| matches!(k.as_str(), Some("bin" | "test" | "bench" | "example" | "custom-build"));
        dep["targets"].as_array().into_iter().flatten().find(|t| !t["kind"].as_array().into_iter().flatten().any(not_lib)).and_then(|t| t["name"].as_str())
    }
    let deps = pkg["dependencies"].as_array().into_iter().flatten();
    deps.filter(|d| (d["kind"].is_null() || (dev && d["kind"] == "dev")) && d["optional"] != true && d["target"].is_null()).all(|d| {
        let Some(lib) = packages.iter().find(|p| p["name"] == d["name"]).and_then(lib_of) else { return true };
        let name = d["rename"].as_str().unwrap_or(lib).replace('-', "_");
        args.iter().any(|a| a.starts_with(&format!("{name}=")))
    })
}

/// The features of a workspace `package` a check with `selection` turns on, `None` for every one: `default` unless
/// turned off, the requested ones, and what each of those enables in turn.
fn enabled_features(package: &Value, selection: Selection) -> Option<HashSet<String>> {
    if selection.all {
        return None;
    }
    let (name, table) = (package["name"].as_str().unwrap_or_default(), &package["features"]);
    let mut on: Vec<String> = Vec::new();
    if !selection.no_default && table.get("default").is_some() {
        on.push("default".into());
    }
    for f in selection.features.unwrap_or_default().split([',', ' ']).filter(|f| !f.is_empty()) {
        match f.split_once('/') {
            Some((pkg, feat)) if pkg == name => on.push(feat.to_string()),
            Some(_) => {}
            None => on.push(f.to_string()),
        }
    }
    let mut seen = HashSet::new();
    while let Some(f) = on.pop() {
        if seen.insert(f.clone()) {
            on.extend(table[&f].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|e| !e.starts_with("dep:") && !e.contains('/')).map(str::to_string));
        }
    }
    Some(seen)
}

/// The units of the workspace's targets, from `cargo metadata --no-deps`. A build script is left out (an edit of one
/// goes to Cargo), and so is a target whose required features the check does not turn on (see
/// [`crate::indexer::required_features`]).
pub(crate) fn expected_units(metadata: &Value, selection: Selection) -> Vec<ExpectedUnit> {
    let mut units = Vec::new();
    for package in metadata["packages"].as_array().into_iter().flatten() {
        let enabled = enabled_features(package, selection);
        for target in package["targets"].as_array().into_iter().flatten() {
            let kinds: Vec<&str> = target["kind"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let required = target["required-features"].as_array().into_iter().flatten().filter_map(Value::as_str);
            let skipped = enabled.as_ref().is_some_and(|on| required.clone().any(|f| !f.contains('/') && !on.contains(f)));
            let (Some(name), Some(src)) = (target["name"].as_str(), target["src_path"].as_str()) else { continue };
            if skipped || kinds.contains(&"custom-build") {
                continue;
            }
            let unit = |test| ExpectedUnit { package: package["name"].as_str().unwrap_or_default().to_string(), target: name.to_string(), root: canonical(Path::new(src)), test };
            if kinds.iter().any(|k| *k == "test" || *k == "bench") {
                units.push(unit(None));
                continue;
            }
            units.push(unit(Some(false)));
            // `--all-targets` checks a library or binary with `test = true` as a test too.
            if target["test"].as_bool() == Some(true) {
                units.push(unit(Some(true)));
            }
        }
    }
    units
}

/// The units of `expected` without a sidecar among `indexed`. A library or binary's test unit is one compiled with
/// `--test`: a second unit without it may be the library built again as a build dependency (review of PR #24), so one
/// under `harness = false` is not told apart, and its next save goes to Cargo.
pub(crate) fn missing_units<'a>(expected: &'a [ExpectedUnit], indexed: &Indexed) -> Vec<&'a ExpectedUnit> {
    expected
        .iter()
        .filter(|u| {
            let (plain, tests) = indexed.get(&(u.package.clone(), u.target.replace('-', "_"), u.root.clone())).copied().unwrap_or_default();
            match u.test {
                Some(false) => plain == 0,
                Some(true) => tests == 0,
                None => plain + tests == 0,
            }
        })
        .collect()
}

/// The crate root a unit was compiled from: its first argument naming a `.rs` file, relative to the workspace root
/// (where Cargo runs rustc) unless absolute.
pub(super) fn crate_root(args: &[String], work_dir: &Path) -> Option<PathBuf> {
    let arg = args.iter().find(|a| a.ends_with(".rs") && !a.starts_with('-'))?;
    Some(canonical(&work_dir.join(arg)))
}

pub(crate) fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
#[path = "coverage_tests.rs"]
mod tests;
