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
//! them, while rust-analyzer analyzes every target; each is checked on its own (`left_out_check`).

use super::cargo;
use super::direct::coverage::Selection;
use super::last_good::{unit_of, Unit};
use ridx_format::{normalize_path, TargetKind};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    /// Whether it is compiled as `unit`. Its package can have a library of its name, whose tests are of the kind of a test.
    pub(super) fn is(&self, unit: &Unit) -> bool {
        let has_its_source = unit.source.as_ref().is_none_or(|source| self.src.as_os_str().is_empty() || *source == normalize_path(&self.src));
        has_its_source && self.name.replace('-', "_") == unit.name && self.kind == unit.kind && self.is_in(Path::new(&unit.root))
    }

    /// Whether it is a program, and `record` of the library of its package, compiled with the features it requires.
    pub(super) fn has_library(&self, record: &Value) -> bool {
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

/// The `check` invocations covering `targets`: one per package and required-feature set, naming each target. One of them that
/// does not compile leaves the others out only with a builder that has no `--keep-going`.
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
            let mut args = vec!["check".to_string(), "--keep-going".to_string(), "--manifest-path".to_string(), manifest_path.display().to_string(), "-p".to_string(), package];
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
    pub(super) features: Vec<String>,
    /// The directories of the workspace's packages by their names.
    pub(super) members: BTreeMap<String, PathBuf>,
    /// The newest Rust version that one of them asks for.
    pub(super) rust_version: Option<String>,
}

impl SkippedTargets {
    /// Those the check of `manifest_path` with `selection` leaves out.
    pub(super) fn of(manifest_path: &Path, selection: Selection) -> Self {
        let output = Command::new(cargo::program()).args(["metadata", "--format-version", "1", "--no-deps", "--manifest-path"]).arg(manifest_path).output();
        let metadata = output.ok().and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok());
        let packages = || metadata.iter().flat_map(|metadata| metadata["packages"].as_array()).flatten();
        let rust_version = packages().filter_map(|package| package["rust_version"].as_str()).max_by_key(|version| cargo::version_of(version)).map(str::to_string);
        let features: Vec<String> = selection.features.unwrap_or_default().split([',', ' ']).filter(|f| !f.is_empty()).map(str::to_string).collect();
        let targets = metadata.as_ref().filter(|_| !selection.all).map(|metadata| skipped_targets(metadata, &features, selection.no_default)).unwrap_or_default();
        let members = packages().map(package_of).collect();
        Self { targets, features, members, rust_version }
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
        assert!(args.iter().all(|args| args.iter().any(|arg| arg == "--keep-going")), "one that does not compile keeps none of the others out");
        assert!(args.iter().any(|a| a.ends_with(&["--example".into(), "find".into(), "--example".into(), "01_quick".into(), "--features".into(), "cargo".into()])));
        assert!(skipped_targets(&meta, &["cargo".to_string(), "derive".to_string()], false).is_empty());
    }

    #[test]
    fn test_the_packages_are_known_with_all_features_too() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("Cargo.toml");
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "").unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        let program = "[[bin]]\nname = \"app\"\npath = \"src/main.rs\"\nrequired-features = [\"ui\"]\n";
        std::fs::write(&manifest, format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n[features]\nui = []\n{program}")).unwrap();
        let of = |all: bool| {
            let left_out = SkippedTargets::of(&manifest, Selection { all, ..Selection::default() });
            (left_out.targets.len(), left_out.members.into_keys().collect::<Vec<_>>())
        };
        assert_eq!((of(false), of(true)), ((1, vec!["app".to_string()]), (0, vec!["app".to_string()])));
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
}
