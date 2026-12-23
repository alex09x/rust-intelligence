/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Targets whose `required-features` the indexed feature set does not enable. `cargo check --all-targets` skips
//! them, while rust-analyzer analyzes every target; each is checked on its own with exactly its required features.
//! Its own shard joins the variant, and with a program the library of its package as the program has it; the other
//! crates keep the variant's feature set.

use super::adopt::adopt;
use super::check::Check;
use super::direct::coverage::Selection;
use super::last_good::{object_of, pick_sidecars, rebuilt, sidecars, unit_of, Unit};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

/// Lets Mitts cache units compiled through a rustc wrapper (off by default: it cannot know the wrapper is deterministic).
pub(super) const MITTS_WRAPPER_CACHE_ENV: &str = "MITTS_RUSTC_WRAPPER_CACHE";
/// Namespaces Mitts's wrapper cache.
const MITTS_WRAPPER_SALT_ENV: &str = "MITTS_RUSTC_WRAPPER_SALT";

/// A target `cargo check` skips under the variant's features.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedTarget {
    pub package: String,
    /// The directory of the package.
    pub root: PathBuf,
    /// `example`, `test`, `bench` or `bin`.
    pub kind: String,
    pub name: String,
    pub required: Vec<String>,
}

impl SkippedTarget {
    /// Whether it is compiled as `unit`. Its package can have a library of its name.
    fn is(&self, (name, kind, root): &Unit) -> bool {
        self.name.replace('-', "_") == *name && self.kind == *kind && self.is_in(Path::new(root))
    }

    /// Whether `record` is of the library of its package, compiled with the features it requires.
    fn has_library(&self, record: &Value) -> bool {
        let features = record["enabled_features"].as_array().map(Vec::as_slice).unwrap_or_default();
        self.required.iter().all(|f| f.contains('/') || features.iter().any(|has| has == f))
            && unit_of(record).is_some_and(|(_, kind, root)| kind == "lib" && self.is_in(Path::new(&root)))
    }

    /// Whether `root` is the directory of its package.
    fn is_in(&self, root: &Path) -> bool {
        self.root == root || self.root.canonicalize().is_ok_and(|own| root.canonicalize().is_ok_and(|root| own == root))
    }
}

/// The targets of `metadata` (the `cargo metadata --no-deps` JSON) whose required features are not all enabled
/// by the package's default features plus `features`.
pub fn skipped_targets(metadata: &serde_json::Value, features: &[String], no_default_features: bool) -> Vec<SkippedTarget> {
    let mut out = Vec::new();
    for pkg in metadata["packages"].as_array().into_iter().flatten() {
        let package = pkg["name"].as_str().unwrap_or_default().to_string();
        let root = Path::new(pkg["manifest_path"].as_str().unwrap_or_default()).parent().unwrap_or(Path::new(""));
        let enabled = enabled_features(pkg, features, no_default_features);
        for t in pkg["targets"].as_array().into_iter().flatten() {
            let required: Vec<String> = t["required-features"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_string)).collect();
            let kind = t["kind"].as_array().and_then(|k| k.first()).and_then(|k| k.as_str()).unwrap_or_default();
            if required.is_empty() || !matches!(kind, "example" | "test" | "bench" | "bin") || required.iter().all(|f| enabled.contains(f)) {
                continue;
            }
            let name = t["name"].as_str().unwrap_or_default().to_string();
            out.push(SkippedTarget { package: package.clone(), root: root.to_path_buf(), kind: kind.to_string(), name, required });
        }
    }
    out
}

/// The features a package has enabled: `default` (unless disabled) and `requested`, closed over the features
/// each enables within the package.
fn enabled_features(pkg: &serde_json::Value, requested: &[String], no_default_features: bool) -> Vec<String> {
    let mut stack: Vec<String> = requested.iter().map(|f| f.rsplit('/').next().unwrap_or(f).to_string()).collect();
    if !no_default_features {
        stack.push("default".to_string());
    }
    let mut enabled = Vec::new();
    while let Some(f) = stack.pop() {
        if enabled.contains(&f) {
            continue;
        }
        for sub in pkg["features"][&f].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
            if !sub.contains('/') && !sub.starts_with("dep:") {
                stack.push(sub.to_string());
            }
        }
        enabled.push(f);
    }
    enabled
}

/// The `check` invocations covering `targets`: one per package and required-feature set, naming each target.
pub fn check_args(targets: &[SkippedTarget], manifest_path: &Path, features: &[String]) -> Vec<Vec<String>> {
    let mut groups: BTreeMap<(String, Vec<String>), Vec<&SkippedTarget>> = BTreeMap::new();
    for t in targets {
        let mut feats = t.required.clone();
        feats.sort();
        groups.entry((t.package.clone(), feats)).or_default().push(t);
    }
    groups
        .into_iter()
        .map(|((package, feats), ts)| {
            let mut args = vec!["check".to_string(), "--manifest-path".to_string(), manifest_path.display().to_string(), "-p".to_string(), package];
            for t in ts {
                args.push(format!("--{}", t.kind));
                args.push(t.name.clone());
            }
            let all: Vec<String> = feats.into_iter().chain(features.iter().cloned()).collect();
            args.push("--features".to_string());
            args.push(all.join(","));
            args
        })
        .collect()
}

/// The targets of a workspace that its check leaves out.
#[derive(Debug, Default)]
pub(super) struct SkippedTargets {
    pub(super) targets: Vec<SkippedTarget>,
    /// The features the check has.
    features: Vec<String>,
}

impl SkippedTargets {
    /// Those the check of `manifest_path` with `selection` leaves out.
    pub(super) fn of(manifest_path: &Path, selection: Selection) -> Self {
        let output = Command::new("cargo").args(["metadata", "--format-version", "1", "--no-deps", "--manifest-path"]).arg(manifest_path).output();
        let metadata = output.ok().and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok()).filter(|_| !selection.all);
        let features: Vec<String> = selection.features.unwrap_or_default().split([',', ' ']).filter(|f| !f.is_empty()).map(str::to_string).collect();
        let targets = metadata.map(|metadata| skipped_targets(&metadata, &features, selection.no_default)).unwrap_or_default();
        Self { targets, features }
    }

    /// Whether `unit` is one of them.
    pub(super) fn have(&self, unit: &Unit) -> bool {
        self.targets.iter().any(|t| t.is(unit))
    }

    /// Those that were not compiled into `dir` since `started`.
    fn missing_in(&self, dir: &Path, started: SystemTime) -> Self {
        let compiled = rebuilt(&sidecars(&dir.join(".deps"), started));
        let targets = self.targets.iter().filter(|t| !compiled.keys().any(|unit| t.is(unit))).cloned().collect();
        Self { targets, features: self.features.clone() }
    }

    /// Checks them with their features and puts their own shards into `variant_out_dir`. Failures are reported and leave
    /// the variant as the check that began at `started` left it.
    pub(super) fn index(&self, check: &Check, manifest_path: &Path, variant_out_dir: &Path, started: SystemTime) {
        // One that check compiled after all (another package enabled its features) keeps that shard.
        let missing = self.missing_in(variant_out_dir, started);
        if missing.targets.is_empty() {
            return;
        }
        eprintln!("  Extra targets  : {} with required features", missing.targets.len());
        let Some(scratch) = variant_out_dir.parent().map(|p| p.join(format!(".required_features-{}", variant_out_dir.file_name().unwrap_or_default().to_string_lossy()))) else {
            return;
        };
        // The driver knows the crates of a unit by their records, and what the main check compiled is not compiled again.
        // The records of the targets themselves are written here.
        let _ = fs::remove_dir_all(&scratch);
        let _ = fs::create_dir_all(scratch.join(".deps"));
        let _ = super::session::link_files(&variant_out_dir.join(".deps"), &scratch.join(".deps"));
        let is_own = |record: &Value| unit_of(record).is_some_and(|unit| missing.have(&unit));
        for record in pick_sidecars(&scratch, is_own) {
            let _ = fs::remove_file(record);
        }
        // The cache is scoped to this run: units cached by an earlier run (the variant was removed, the cache kept)
        // would be served without running the driver and leave the targets without shards, and the uncached retry
        // below would find them fresh and not compile them either.
        let nonce = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let salt = format!("{}ridx-{}-{nonce}", std::env::var(MITTS_WRAPPER_SALT_ENV).unwrap_or_default(), std::process::id());
        let run = |args: &[String], cached: bool| {
            let mut cmd = Command::new(check.builder.as_str());
            cmd.current_dir(check.work_dir).args(args).args(super::low_memory::job_args());
            cmd.env_remove(MITTS_WRAPPER_CACHE_ENV).envs(check.envs.iter().map(|(name, value)| (name, value))).env("RIDX_OUT_DIR", &scratch);
            if cached {
                cmd.env(MITTS_WRAPPER_CACHE_ENV, "1");
                cmd.env(MITTS_WRAPPER_SALT_ENV, &salt);
            }
            super::kept_files::tell_given(&mut cmd);
            match cmd.output() {
                Ok(o) if o.status.success() || cached => {}
                Ok(o) => eprintln!("  warning: check of required-feature targets failed ({}): {}", o.status, args.join(" ")),
                Err(e) => eprintln!("  warning: could not run check of required-feature targets: {e}"),
            }
        };
        // The feature sets share nearly all their dependencies, and only the targets' own shards are kept: Mitts may
        // serve the rest from its cache. A cached unit does not run the driver, so a target whose own unit was cached
        // gets no shard; it is checked again without the cache.
        if check.builder == super::builder::IndexBuilder::Mitts {
            for args in check_args(&missing.targets, manifest_path, &self.features) {
                run(&args, true);
            }
        }
        for args in check_args(&missing.missing_in(&scratch, SystemTime::UNIX_EPOCH).targets, manifest_path, &self.features) {
            run(&args, false);
        }
        // Of the workspace libraries compiled again with the extra features only a program's own joins the variant: all of
        // them would duplicate every library per feature set. What the feature adds to that library is in no other unit,
        // and the fast path compiles the program against it.
        let is_library =
            |record: &Value| object_of(record).is_some_and(|shard| shard.starts_with(&scratch)) && missing.targets.iter().any(|t| t.kind == "bin" && t.has_library(record));
        adopt(&pick_sidecars(&scratch, is_library), variant_out_dir);
        adopt(&pick_sidecars(&scratch, is_own), variant_out_dir);
        // One that did not build has its last index, which names the library as the run of Mitts before did.
        adopt(&pick_sidecars(variant_out_dir, |record| is_own(record) && record.get("kept_from").is_some()), variant_out_dir);
        let _ = fs::remove_dir_all(&scratch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_skipped_targets_and_their_checks() {
        let meta = json!({ "packages": [{
            "name": "clap",
            "features": { "default": ["std", "color"], "std": [], "color": [], "cargo": [], "derive": ["dep:clap_derive"] },
            "targets": [
                { "name": "clap", "kind": ["lib"], "required-features": [] },
                { "name": "find", "kind": ["example"], "required-features": ["cargo"] },
                { "name": "colors", "kind": ["example"], "required-features": ["color"] },
                { "name": "01_quick", "kind": ["example"], "required-features": ["cargo"] },
                { "name": "derive_ui", "kind": ["test"], "required-features": ["derive", "cargo"] }
            ]
        }]});
        let skipped = skipped_targets(&meta, &[], false);
        let names: Vec<&str> = skipped.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["find", "01_quick", "derive_ui"]);
        let args = check_args(&skipped, Path::new("/w/Cargo.toml"), &[]);
        assert_eq!(args.len(), 2);
        assert!(args.iter().any(|a| a.ends_with(&["--example".into(), "find".into(), "--example".into(), "01_quick".into(), "--features".into(), "cargo".into()])));
        assert!(skipped_targets(&meta, &["cargo".to_string(), "derive".to_string()], false).is_empty());
    }
}
