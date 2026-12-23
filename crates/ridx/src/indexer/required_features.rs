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
use super::direct::{coverage::Selection, waiting::Waiting};
use super::last_good::{delete, kept_from_elsewhere, object_of, pick_sidecars, rebuilt, sidecars, unit_of, Unit};
use ridx_format::TargetKind;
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkippedTarget {
    pub package: String,
    /// The directory of the package.
    pub root: PathBuf,
    /// The crate name of the package's library.
    pub library: Option<String>,
    /// `example`, `test`, `bench` or `bin`.
    pub kind: String,
    pub name: String,
    /// The root file.
    pub src: PathBuf,
    pub required: Vec<String>,
    /// Those of the required features that are of the package itself and off.
    pub off: Vec<String>,
}

impl SkippedTarget {
    /// Whether it is compiled as `unit`. Its package can have a library of its name.
    fn is(&self, unit: &Unit) -> bool {
        self.name.replace('-', "_") == unit.name && self.kind == unit.kind && self.is_in(Path::new(&unit.root))
    }

    /// Whether it is a program, and `record` of the library of its package, compiled with the features it requires.
    fn has_library(&self, record: &Value) -> bool {
        let features = record["enabled_features"].as_array().map(Vec::as_slice).unwrap_or_default();
        self.kind == "bin"
            && record["target_kind"] == "lib"
            && self.library.as_deref().is_some_and(|library| record["name"] == library)
            && self.required.iter().all(|f| f.contains('/') || features.iter().any(|has| has == f))
            && record["source_root"].as_str().is_some_and(|root| self.is_in(Path::new(root)))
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
        let (package, root) = package_of(pkg);
        let enabled = enabled_features(pkg, features, no_default_features);
        let targets = pkg["targets"].as_array().map(Vec::as_slice).unwrap_or_default();
        let kind_of = |t: &serde_json::Value| t["kind"][0].as_str().unwrap_or_default().to_string();
        let name_of = |t: &serde_json::Value| t["name"].as_str().unwrap_or_default().to_string();
        let library = targets.iter().find(|t| TargetKind::parse(&kind_of(t)) == Some(TargetKind::Lib)).map(|t| name_of(t).replace('-', "_"));
        for t in targets {
            let required: Vec<String> = t["required-features"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_string)).collect();
            let kind = kind_of(t);
            if required.is_empty() || !matches!(kind.as_str(), "example" | "test" | "bench" | "bin") || required.iter().all(|f| enabled.contains(f)) {
                continue;
            }
            let src = t["src_path"].as_str().unwrap_or_default().into();
            let off = required.iter().filter(|f| !f.contains('/') && !enabled.contains(f)).cloned().collect();
            out.push(SkippedTarget { package: package.clone(), root: root.clone(), library: library.clone(), kind, name: name_of(t), src, required, off });
        }
    }
    out
}

/// The name and the directory of the package `pkg` of `cargo metadata`.
fn package_of(pkg: &serde_json::Value) -> (String, PathBuf) {
    let manifest = Path::new(pkg["manifest_path"].as_str().unwrap_or_default());
    (pkg["name"].as_str().unwrap_or_default().to_string(), manifest.parent().unwrap_or(Path::new("")).to_path_buf())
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
    /// The directories of the workspace's packages by their names.
    members: BTreeMap<String, PathBuf>,
}

impl SkippedTargets {
    /// Those the check of `manifest_path` with `selection` leaves out.
    pub(super) fn of(manifest_path: &Path, selection: Selection) -> Self {
        let output = Command::new("cargo").args(["metadata", "--format-version", "1", "--no-deps", "--manifest-path"]).arg(manifest_path).output();
        let metadata = output.ok().and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok()).filter(|_| !selection.all);
        let features: Vec<String> = selection.features.unwrap_or_default().split([',', ' ']).filter(|f| !f.is_empty()).map(str::to_string).collect();
        let targets = metadata.as_ref().map(|metadata| skipped_targets(metadata, &features, selection.no_default)).unwrap_or_default();
        let members = metadata.iter().flat_map(|metadata| metadata["packages"].as_array()).flatten().map(package_of).collect();
        Self { targets, features, members }
    }

    /// Whether `record` is of a library as a program among them has it, with features that are off for the check.
    pub(super) fn have_library(&self, record: &Value) -> bool {
        self.targets.iter().any(|t| !t.off.is_empty() && t.has_library(record))
    }

    /// The unit `record` describes. Such a library is another unit than the check's, which lacks the code behind those
    /// features, and keeps its last index when it does not compile.
    pub(super) fn unit_of(&self, record: &Value) -> Option<Unit> {
        let features = self.have_library(record).then(|| record["enabled_features"].to_string());
        Some(Unit { features, ..unit_of(record)? })
    }

    /// Whether the check leaves `unit` out: it is one of them, or such a library.
    pub(super) fn have(&self, unit: &Unit) -> bool {
        unit.features.is_some() || self.targets.iter().any(|t| t.is(unit))
    }

    /// Those that were not compiled into `dir` since `started`.
    fn missing_in(&self, dir: &Path, started: SystemTime) -> Self {
        let compiled = rebuilt(&sidecars(&dir.join(".deps"), started), self);
        let targets = self.targets.iter().filter(|t| !compiled.keys().any(|unit| t.is(unit))).cloned().collect();
        Self { targets, features: self.features.clone(), members: self.members.clone() }
    }

    /// Has those indexed in `variant_out_dir` that the check that began at `started` left out.
    pub(super) fn index(&self, check: &Check, manifest_path: &Path, variant_out_dir: &Path, started: SystemTime) {
        Waiting::default().write(variant_out_dir);
        // One that check compiled after all (another package enabled its features) keeps that shard.
        let left_out = self.missing_in(variant_out_dir, started);
        let missing = if left_out.targets.is_empty() { left_out } else { left_out.compile(check, manifest_path, variant_out_dir) };
        // With other features than before, a library compiled now is not the unit that was kept for its program.
        let superseded = |record: &Value| kept_from_elsewhere(record) && self.have_library(record) && !missing.have_library(record);
        delete(variant_out_dir, &pick_sidecars(variant_out_dir, superseded));
    }

    /// Checks them with their features, puts their own shards into `variant_out_dir`, and returns those that did not
    /// compile. They are reported, and keep the index they have there.
    fn compile(&self, check: &Check, manifest_path: &Path, variant_out_dir: &Path) -> Self {
        eprintln!("  Extra targets  : {} with required features", self.targets.len());
        let scratch = variant_out_dir.with_file_name(format!(".required_features-{}", variant_out_dir.file_name().unwrap_or_default().to_string_lossy()));
        // The driver knows the crates of a unit by their records, and what the main check compiled is not compiled again.
        // The records of the targets themselves are written here.
        let _ = fs::remove_dir_all(&scratch);
        let _ = fs::create_dir_all(scratch.join(".deps"));
        let _ = super::session::link_files(&variant_out_dir.join(".deps"), &scratch.join(".deps"));
        let is_own = |record: &Value| unit_of(record).is_some_and(|unit| self.have(&unit));
        for record in pick_sidecars(&scratch, is_own) {
            let _ = fs::remove_file(record);
        }
        // The cache is scoped to this run: units cached by an earlier run (the variant was removed, the cache kept)
        // would be served without running the driver and leave the targets without shards, and the uncached retry
        // below would find them fresh and not compile them either.
        let nonce = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let salt = format!("{}ridx-{}-{nonce}", std::env::var(MITTS_WRAPPER_SALT_ENV).unwrap_or_default(), std::process::id());
        // Returns what the builder says when it fails without the cache.
        let run = |args: &[String], cached: bool| -> String {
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
                Ok(o) => {
                    eprintln!("  warning: check of required-feature targets failed ({}): {}", o.status, args.join(" "));
                    return String::from_utf8_lossy(&o.stderr).into_owned();
                }
                Err(e) => eprintln!("  warning: could not run check of required-feature targets: {e}"),
            }
            String::new()
        };
        // The feature sets share nearly all their dependencies, and only the targets' own shards are kept: Mitts may
        // serve the rest from its cache. A cached unit does not run the driver, so a target whose own unit was cached
        // gets no shard; it is checked again without the cache.
        if check.builder == super::builder::IndexBuilder::Mitts {
            for args in check_args(&self.targets, manifest_path, &self.features) {
                run(&args, true);
            }
        }
        let missing = self.missing_in(&scratch, SystemTime::UNIX_EPOCH);
        // Its library is compiled again too, under another name when Mitts names units by their content.
        let is_new = |record: &Value| object_of(record).is_some_and(|shard| shard.starts_with(&scratch));
        for record in pick_sidecars(&scratch, |record| is_new(record) && missing.targets.iter().any(|t| t.has_library(record))) {
            let _ = fs::remove_file(record);
        }
        let began = SystemTime::now();
        let messages: String = check_args(&missing.targets, manifest_path, &self.features).iter().map(|args| run(args, false)).collect();

        // Of the workspace libraries compiled again with the extra features only a program's own joins the variant: all of
        // them would duplicate every library per feature set. What the feature adds to that library is in no other unit,
        // and the fast path compiles the program against it.
        adopt(&pick_sidecars(&scratch, |record| is_new(record) && self.targets.iter().any(|t| t.has_library(record))), variant_out_dir);
        adopt(&pick_sidecars(&scratch, is_own), variant_out_dir);
        // One that did not build has its last index, which names the libraries as the run of Mitts before did.
        adopt(&pick_sidecars(variant_out_dir, |record| kept_from_elsewhere(record) && self.have_library(record)), variant_out_dir);
        adopt(&pick_sidecars(variant_out_dir, |record| kept_from_elsewhere(record) && is_own(record)), variant_out_dir);
        let missing = self.missing_in(&scratch, SystemTime::UNIX_EPOCH);
        let _ = fs::remove_dir_all(&scratch);
        if !missing.targets.is_empty() && !messages.is_empty() {
            let records: Vec<Value> = sidecars(&variant_out_dir.join(".deps"), began).into_iter().map(|(_, record, _)| record).collect();
            Waiting::new(&missing.targets, &missing.failed(&messages), &records, began).write(variant_out_dir);
        }
        missing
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

    #[test]
    fn test_the_library_a_program_has_with_more_features() {
        let target = |name: &str, kind: &str, required: &[&str]| json!({ "name": name, "kind": [kind], "required-features": required });
        let targets = [target("my-app", "cdylib", &[]), target("ui", "bin", &["std", "ui"]), target("remote", "bin", &["net/tls"]), target("it", "test", &["slow"])];
        let meta = json!({ "packages": [{ "name": "app", "manifest_path": "/w/app/Cargo.toml", "features": { "default": ["std"] }, "targets": targets }] });
        let left_out = SkippedTargets { targets: skipped_targets(&meta, &[], false), ..SkippedTargets::default() };
        let is_other = |name: &str, kind: &str, root: &str, features: &[&str]| {
            let record = json!({ "name": name, "target_kind": kind, "source_root": root, "enabled_features": features });
            let unit = left_out.unit_of(&record).unwrap();
            assert_eq!(unit.features.is_some(), left_out.have_library(&record));
            left_out.have(&unit)
        };
        assert!(is_other("my_app", "lib", "/w/app", &["default", "std", "ui"]));
        assert!(!is_other("my_app", "lib", "/w/app", &["default", "std"]), "the check compiles it, for `remote` too");
        assert!(!is_other("my_app", "lib", "/w/app", &["default", "slow", "std"]), "a test has it");
        assert!(!is_other("my_app", "test", "/w/app", &["default", "std", "ui"]) && !is_other("my_app", "lib", "/w/other", &["std", "ui"]));
        assert!(!is_other("app", "lib", "/w/app", &["std", "ui"]), "the library had this name before");
    }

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
