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

use serde_json::Value;
use std::collections::HashSet;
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

/// Whether each unit the check of `manifest_path`'s workspace compiles has a sidecar in `deps_dir`; the first ones
/// without are named. `false` when the targets or the sidecars cannot be read.
pub(crate) fn every_target_indexed(manifest_path: &Path, deps_dir: &Path, work_dir: &Path) -> bool {
    let output = Command::new("cargo").args(["metadata", "--format-version", "1", "--no-deps", "--manifest-path"]).arg(manifest_path).output();
    let Some(metadata) = output.ok().filter(|o| o.status.success()).and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok()) else { return false };
    let Some((_, units, _)) = super::units::read_units(deps_dir, work_dir) else { return false };
    let indexed: HashSet<(PathBuf, bool)> = units.iter().filter_map(|(_, _, args, ..)| Some((crate_root(args, work_dir)?, args.iter().any(|a| a == "--test")))).collect();
    let expected = expected_units(&metadata);
    let missing = missing_units(&expected, &indexed);
    for unit in missing.iter().take(3) {
        eprintln!("  Not indexed    : `{}` of {}{}", unit.target, unit.package, if unit.test == Some(true) { " as a test" } else { "" });
    }
    missing.is_empty()
}

/// The units of the workspace's targets, from `cargo metadata --no-deps`. A build script is left out (an edit of one
/// goes to Cargo), and so is a target with required features, which Cargo checks only when they are on (see
/// [`crate::indexer::required_features`]).
pub(crate) fn expected_units(metadata: &Value) -> Vec<ExpectedUnit> {
    let mut units = Vec::new();
    for package in metadata["packages"].as_array().into_iter().flatten() {
        for target in package["targets"].as_array().into_iter().flatten() {
            let kinds: Vec<&str> = target["kind"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let required = target["required-features"].as_array().is_some_and(|f| !f.is_empty());
            let (Some(name), Some(src)) = (target["name"].as_str(), target["src_path"].as_str()) else { continue };
            if required || kinds.contains(&"custom-build") {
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

/// The units of `expected` without a sidecar among `indexed` (crate root, compiled as a test).
pub(crate) fn missing_units<'a>(expected: &'a [ExpectedUnit], indexed: &HashSet<(PathBuf, bool)>) -> Vec<&'a ExpectedUnit> {
    let has = |root: &Path, test: bool| indexed.contains(&(root.to_path_buf(), test));
    expected
        .iter()
        .filter(|u| match u.test {
            Some(test) => !has(&u.root, test),
            None => !has(&u.root, true) && !has(&u.root, false),
        })
        .collect()
}

/// The crate root a unit was compiled from: its first argument naming a `.rs` file, relative to the workspace root
/// (where Cargo runs rustc) unless absolute.
fn crate_root(args: &[String], work_dir: &Path) -> Option<PathBuf> {
    let arg = args.iter().find(|a| a.ends_with(".rs") && !a.starts_with('-'))?;
    Some(canonical(&work_dir.join(arg)))
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
#[path = "coverage_tests.rs"]
mod tests;
