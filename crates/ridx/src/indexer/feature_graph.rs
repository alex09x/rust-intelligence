/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Feature/cfg graph resolution (`cargo metadata`) and `Cargo.lock` fingerprinting.

use ridx_format::TargetKind;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Computes the 16-hex FNV-1a digest of `work_dir/Cargo.lock` if present.
pub fn compute_cargo_lock_hash(work_dir: &Path) -> Option<String> {
    let bytes = fs::read(work_dir.join("Cargo.lock")).ok()?;
    Some(format!("{:016x}", ridx_format::fnv1a_64(&bytes)))
}

/// Normalizes a raw CLI `--features` string into a sorted, deduplicated list of feature tokens.
pub fn normalize_feature_list(features: Option<&str>) -> Vec<String> {
    let Some(raw) = features else {
        return Vec::new();
    };
    let set: BTreeSet<String> = raw.split([',', ' ']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    set.into_iter().collect()
}

/// Queries the host target triple from `rustc -vV`.
pub fn detect_host_triple() -> Option<String> {
    let out = Command::new("rustc").arg("-vV").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().find_map(|l| l.strip_prefix("host:").map(|r| r.trim().to_string()))
}

#[derive(Debug, Clone)]
pub struct ResolvedPackageNode {
    pub id: String,
    pub name: String,
    pub crate_name: String,
    pub version: String,
    pub feature_key: String,
    pub manifest_dir: PathBuf,
    pub is_workspace_member: bool,
    pub enabled_features: Vec<String>,
    pub normal_or_build_deps: Vec<String>,
    pub all_deps: Vec<String>,
    pub feature_activated_deps: Vec<String>,
    /// Those of its build script.
    pub build_deps: Vec<String>,
    /// Of a package of the workspace: what can be compiled of it.
    pub targets: Vec<PackageTarget>,
}

impl ResolvedPackageNode {
    /// Whether `spec`, as `--package` takes it, is this package: `my-app`, `my-app@0.1.0` or the id.
    pub fn is(&self, spec: &str) -> bool {
        let (name, version) = spec.split_once(['@', ':']).unwrap_or((spec, &self.version));
        let is_version = self.version == version || self.version.strip_prefix(version).is_some_and(|rest| rest.starts_with('.'));
        spec == self.id || (name == self.name || name == self.crate_name) && is_version
    }
}

/// A target of a package, as Cargo tells of it.
#[derive(Debug, Clone)]
pub struct PackageTarget {
    pub name: String,
    pub kind: TargetKind,
    /// The root file.
    pub src: PathBuf,
    /// Whether `cargo test` compiles it, as it does a library, a program and a test unless their `test = false`.
    pub test: bool,
    pub required_features: Vec<String>,
}

fn targets_of(package: &serde_json::Value) -> Vec<PackageTarget> {
    let read = |target: &serde_json::Value| {
        let kind = TargetKind::parse(target["kind"][0].as_str()?)?;
        let required_features = target["required-features"].as_array().into_iter().flatten().filter_map(|feature| feature.as_str().map(str::to_string)).collect();
        Some(PackageTarget { name: target["name"].as_str()?.to_string(), kind, src: target["src_path"].as_str()?.into(), test: target["test"] == true, required_features })
    };
    package["targets"].as_array().into_iter().flatten().filter_map(read).collect()
}

#[derive(Debug, Clone)]
pub struct ResolvedFeatureGraph {
    pub effective_target: String,
    pub host_triple: Option<String>,
    pub nodes: BTreeMap<String, ResolvedPackageNode>,
    pub active_ids: BTreeSet<String>,
    pub crate_features: BTreeMap<String, Vec<String>>,
}

impl ResolvedFeatureGraph {
    /// Resolves unified dependency and per-crate feature graph using the default resolved `IndexBuilder`.
    pub fn resolve(manifest_path: &Path, target: Option<&str>, package: Option<&str>, features: Option<&str>, no_default_features: bool, all_features: bool) -> Option<Self> {
        Self::resolve_with_builder(super::builder::IndexBuilder::resolve(None), manifest_path, target, package, features, no_default_features, all_features)
    }

    /// Resolves unified dependency and per-crate feature graph via `mitts metadata` (or `cargo metadata`).
    pub fn resolve_with_builder(
        builder: super::builder::IndexBuilder,
        manifest_path: &Path,
        target: Option<&str>,
        package: Option<&str>,
        features: Option<&str>,
        no_default_features: bool,
        all_features: bool,
    ) -> Option<Self> {
        let host_triple = detect_host_triple();
        let effective_target = match target {
            Some(t) if !t.is_empty() && t != "host" => t.to_string(),
            _ => host_triple.clone()?,
        };

        let run_meta = |builder: super::builder::IndexBuilder| -> Option<std::process::Output> {
            let mut cmd = Command::new(builder.program());
            cmd.args(["metadata", "--format-version", "1"]);
            super::cargo::of_manifest(&mut cmd, manifest_path);
            cmd.args(["--filter-platform", &effective_target]);
            let norm_feats = normalize_feature_list(features);
            if !norm_feats.is_empty() {
                cmd.arg("--features").arg(norm_feats.join(","));
            }
            if no_default_features {
                cmd.arg("--no-default-features");
            }
            if all_features {
                cmd.arg("--all-features");
            }
            cmd.output().ok().filter(|o| o.status.success())
        };

        use super::builder::IndexBuilder::{Cargo, Mitts};
        let out = run_meta(builder).or_else(|| (builder == Mitts).then(|| run_meta(Cargo)).flatten())?;
        let meta: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        let ws_members: HashSet<String> = meta.get("workspace_members")?.as_array()?.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();

        let mut pkg_meta: HashMap<String, (String, String, PathBuf, HashSet<String>)> = HashMap::new();
        let mut targets: HashMap<String, Vec<PackageTarget>> = HashMap::new();
        for pkg in meta.get("packages")?.as_array()? {
            let id = pkg.get("id")?.as_str()?.to_string();
            let name = pkg.get("name")?.as_str()?.to_string();
            let version = pkg.get("version")?.as_str().unwrap_or("0.0.0").to_string();
            let mp = PathBuf::from(pkg.get("manifest_path")?.as_str()?);
            let mdir = mp.parent().map(|p| p.canonicalize().unwrap_or_else(|_| p.to_path_buf())).unwrap_or_default();
            let mut alias_map: HashMap<&str, &str> = HashMap::new();
            if let Some(deps) = pkg.get("dependencies").and_then(|v| v.as_array()) {
                for dep in deps {
                    if let (Some(dn), Some(rn)) = (dep.get("name").and_then(|v| v.as_str()), dep.get("rename").and_then(|v| v.as_str())) {
                        alias_map.insert(rn, dn);
                    }
                }
            }
            let mut subfeat_pkgs = HashSet::new();
            if let Some(fmap) = pkg.get("features").and_then(|v| v.as_object()) {
                for item in fmap.values().filter_map(|v| v.as_array()).flat_map(|a| a.iter()).filter_map(|v| v.as_str()) {
                    if let Some((dep_ref, _)) = item.split_once('/') {
                        let clean = dep_ref.strip_suffix('?').unwrap_or(dep_ref);
                        subfeat_pkgs.insert(alias_map.get(clean).copied().unwrap_or(clean).to_string());
                    }
                }
            }
            if ws_members.contains(&id) {
                targets.insert(id.clone(), targets_of(pkg));
            }
            pkg_meta.insert(id, (name, version, mdir, subfeat_pkgs));
        }

        let resolve_nodes = meta.get("resolve")?.get("nodes")?.as_array()?;
        let mut nodes = BTreeMap::new();
        for n in resolve_nodes {
            let id = n.get("id")?.as_str()?.to_string();
            let Some((name, version, manifest_dir, subfeat_pkgs)) = pkg_meta.get(&id).cloned() else {
                continue;
            };
            let mut feats: Vec<String> =
                n.get("features").and_then(|f| f.as_array()).map(|arr| arr.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            feats.sort();
            feats.dedup();

            let mut all_deps = Vec::new();
            let mut normal_or_build_deps = Vec::new();
            let mut feature_activated_deps = Vec::new();
            let mut build_deps = Vec::new();
            if let Some(deps) = n.get("deps").and_then(|d| d.as_array()) {
                for d in deps {
                    let Some(dep_id) = d.get("pkg").and_then(|p| p.as_str()).map(str::to_string) else {
                        continue;
                    };
                    if !all_deps.contains(&dep_id) {
                        all_deps.push(dep_id.clone());
                    }
                    let is_non_dev = d
                        .get("dep_kinds")
                        .and_then(|dk| dk.as_array())
                        .map(|arr| arr.is_empty() || arr.iter().any(|k| k.get("kind").and_then(|v| v.as_str()) != Some("dev")))
                        .unwrap_or(true);
                    if d["dep_kinds"].as_array().into_iter().flatten().any(|kind| kind["kind"] == "build") {
                        build_deps.push(dep_id.clone());
                    }
                    if is_non_dev && !normal_or_build_deps.contains(&dep_id) {
                        normal_or_build_deps.push(dep_id.clone());
                    }
                    if pkg_meta.get(&dep_id).is_some_and(|(dn, _, _, _)| subfeat_pkgs.contains(dn)) && !feature_activated_deps.contains(&dep_id) {
                        feature_activated_deps.push(dep_id);
                    }
                }
            }
            let crate_name = name.replace('-', "_");
            let is_workspace_member = ws_members.contains(&id);
            let targets = targets.remove(&id).unwrap_or_default();
            nodes.insert(
                id.clone(),
                ResolvedPackageNode {
                    id,
                    feature_key: name.clone(),
                    name,
                    crate_name,
                    version,
                    manifest_dir,
                    is_workspace_member,
                    enabled_features: feats,
                    normal_or_build_deps,
                    all_deps,
                    feature_activated_deps,
                    build_deps,
                    targets,
                },
            );
        }

        let mut active_ids = BTreeSet::new();
        let mut queue = VecDeque::new();
        for (id, node) in &nodes {
            let is_root = node.is_workspace_member && package.is_none_or(|spec| node.is(spec));
            if is_root && active_ids.insert(id.clone()) {
                queue.push_back((id.clone(), true));
            }
        }
        while let Some((cur_id, include_dev)) = queue.pop_front() {
            let Some(node) = nodes.get(&cur_id) else {
                continue;
            };
            let edges = if include_dev { &node.all_deps } else { &node.normal_or_build_deps };
            for dep_id in edges {
                if nodes.contains_key(dep_id) && active_ids.insert(dep_id.clone()) {
                    queue.push_back((dep_id.clone(), false));
                }
            }
        }

        let mut name_counts: HashMap<String, usize> = HashMap::new();
        for id in &active_ids {
            if let Some(n) = nodes.get(id) {
                *name_counts.entry(n.name.clone()).or_insert(0) += 1;
            }
        }
        let mut crate_features = BTreeMap::new();
        for id in &active_ids {
            if let Some(n) = nodes.get_mut(id) {
                let key = if name_counts.get(&n.name).copied().unwrap_or(0) > 1 { format!("{}@{}", n.name, n.version) } else { n.name.clone() };
                n.feature_key = key.clone();
                crate_features.insert(key, n.enabled_features.clone());
            }
        }

        Some(Self { effective_target, host_triple, nodes, active_ids, crate_features })
    }
}

/// Computes a shared `CARGO_TARGET_DIR` name keyed by `(profile, target, rustflags, toolchain, format_version)`
/// so Cargo incremental fingerprints survive feature toggles while isolating incompatible toolchains/targets.
pub fn compute_shared_cargo_cache_id(profile: &str, effective_target: Option<&str>) -> String {
    let mut buf = format!("{}:{}:v{}:ext{}", profile, effective_target.unwrap_or("host"), ridx_format::CURRENT_FORMAT_VERSION, ridx_format::EXTRACTOR_VERSION,);
    if let Some(driver) = super::cargo::driver_toolchain() {
        buf.push_str(":driver=");
        buf.push_str(&driver);
    }
    if let Ok(rf) = std::env::var("RUSTFLAGS") {
        buf.push_str(":rf=");
        buf.push_str(&rf);
    }
    if let Ok(erf) = std::env::var("CARGO_ENCODED_RUSTFLAGS") {
        buf.push_str(":erf=");
        buf.push_str(&erf);
    }
    if let Ok(tc) = std::env::var("RUSTUP_TOOLCHAIN") {
        buf.push_str(":tc=");
        buf.push_str(&tc);
    }
    format!("{profile}-{:016x}", ridx_format::fnv1a_64(buf.as_bytes()))
}
