/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Sidecar invariance checks and selective Cargo `.fingerprint` pruning for feature switches.

use super::feature_graph::{ResolvedFeatureGraph, ResolvedPackageNode};
use super::replace_file::Staged;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The subdirectory of a variant holding, during a run, the shards of the crates that run rebuilds.
pub(crate) const STALE_DIR: &str = ".stale";

/// Hashes (normalized, raw) of the source files read while seeding, so that a file tracked by many sidecars is read
/// once a run: every example of a package like Bevy's root has its own sidecar, 1,391 of them tracking 741,678 files.
#[derive(Default)]
pub(super) struct SourceHashes {
    known: HashMap<PathBuf, Option<(u64, u64)>>,
    /// Files read from disk.
    pub(super) reads: usize,
}

impl SourceHashes {
    fn of(&mut self, path: &Path) -> Option<(u64, u64)> {
        if let Some(h) = self.known.get(path) {
            return *h;
        }
        self.reads += 1;
        // A file that is not UTF-8 is compared by its bytes alone, as `direct::units::source_hashes` does.
        let h = fs::read(path).ok().map(|b| {
            let raw = ridx_format::fnv1a_64(&b);
            (if std::str::from_utf8(&b).is_ok() { ridx_format::normalized_source_hash(&b) } else { raw }, raw)
        });
        self.known.insert(path.to_path_buf(), h);
        h
    }
}

pub(super) fn variant_node_feature_state(vm: Option<&ridx_format::VariantManifest>, node: &ResolvedPackageNode, effective_target: &str, host_triple: Option<&str>) -> Option<bool> {
    let vm = vm?;
    if vm.crate_features.is_empty() {
        return None;
    }
    let vm_eff_target = vm.target.as_deref().filter(|s| !s.is_empty() && *s != "host").or(host_triple);
    if vm_eff_target.is_some_and(|vt| vt != effective_target) {
        return Some(false);
    }
    let versioned_key = format!("{}@{}", node.name, node.version);
    let recorded = vm.crate_features.get(&versioned_key).or_else(|| vm.crate_features.get(&node.feature_key)).or_else(|| {
        let prefix = format!("{}@", node.name);
        (!vm.crate_features.keys().any(|k| k.starts_with(&prefix))).then(|| vm.crate_features.get(&node.name)).flatten()
    });
    let Some(recorded_feats) = recorded else {
        return Some(false);
    };
    if vm_eff_target == Some(effective_target) {
        Some(recorded_feats == &node.enabled_features)
    } else if recorded_feats != &node.enabled_features {
        Some(false)
    } else {
        None
    }
}

pub(super) fn sidecar_matches_node(val: &serde_json::Value, node: &ResolvedPackageNode, effective_target: &str, variant_feats_matched: bool, hashes: &mut SourceHashes) -> bool {
    if val.get("version").and_then(|v| v.as_str()).unwrap_or("") != node.version {
        return false;
    }
    if !variant_feats_matched {
        let Some(tgt) = val.get("target").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
            return false;
        };
        if tgt != effective_target {
            return false;
        }
        let Some(feat_arr) = val.get("enabled_features").and_then(|v| v.as_array()) else {
            return false;
        };
        let mut recorded_feats: Vec<String> = feat_arr.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
        recorded_feats.sort();
        recorded_feats.dedup();
        if recorded_feats != node.enabled_features {
            return false;
        }
    }

    let Some(obj_str) = val.get("object_path").and_then(|v| v.as_str()) else {
        return false;
    };
    let obj_path = Path::new(obj_str);
    if !obj_path.is_file() {
        return false;
    }

    let is_dep = val.get("is_dependency").and_then(|v| v.as_bool()).unwrap_or(false);
    if is_dep {
        return true;
    }

    let Ok(shard_mtime) = fs::metadata(obj_path).and_then(|m| m.modified()) else {
        return false;
    };
    let build_rs = node.manifest_dir.join("build.rs");
    if build_rs.is_file() && fs::metadata(&build_rs).and_then(|m| m.modified()).is_ok_and(|t| t > shard_mtime) {
        return false;
    }

    let Some(fh_obj) = val.get("file_hashes").and_then(|v| v.as_object()) else {
        return false;
    };
    if fh_obj.is_empty() {
        return false;
    }
    // A sidecar of an older driver lists no own sources, and hashes only the files under the package's directory: a
    // crate that includes files from elsewhere by `#[path]` matched however those changed, and was seeded into every
    // new variant next to the unit Cargo builds now, with definitions of a text months old.
    if !val.get("own_sources").is_some_and(|v| v.is_array()) {
        return false;
    }

    let mut tracked_canon = HashSet::new();
    for (path_key, hash_val) in fh_obj {
        let Some(expected) = hash_val.as_u64() else {
            return false;
        };
        let p = Path::new(path_key);
        let resolved = if p.is_absolute() && p.is_file() {
            p.to_path_buf()
        } else {
            let joined = ridx_format::join_resolving_overlap(&node.manifest_dir, p);
            if joined.is_file() {
                joined
            } else if let Some(ws_cand) = node.manifest_dir.ancestors().skip(1).map(|a| a.join(p)).find(|c| c.is_file()) {
                ws_cand
            } else {
                return false;
            }
        };
        if let Ok(canon) = resolved.canonicalize() {
            tracked_canon.insert(canon);
        }
        let Some((norm_h, raw_h)) = hashes.of(&resolved) else {
            return false;
        };
        if norm_h != expected && raw_h != expected {
            return false;
        }
    }
    // An own source without a hash: drivers up to 0.3.22 hashed only the files under the package's directory, and on
    // BTCR, whose `bot-core` includes all of `src/` by `#[path]`, Cargo rebuilt the crate after an edit there while the
    // driver kept the shard before; this sidecar then matched, Cargo took the crate for fresh, and the shard stayed.
    let mut own = val.get("own_sources").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str());
    if own.any(|f| !tracked_canon.contains(Path::new(f))) {
        return false;
    }

    !crate::indexer::direct::config::has_untracked_rs_files(&node.manifest_dir, &tracked_canon.iter().map(|p| p.display().to_string()).collect(), shard_mtime)
}

pub(super) fn prune_invalidated_artifacts(
    graph: &ResolvedFeatureGraph,
    invalidated_pkg_ids: &HashSet<String>,
    variant_out_dir: &Path,
    cargo_target_dir: &Path,
    profile_name: &str,
) {
    if invalidated_pkg_ids.is_empty() {
        return;
    }

    let mut inv_roots: HashSet<PathBuf> = HashSet::new();
    let mut inv_prefixes: Vec<String> = Vec::new();
    for pkg_id in invalidated_pkg_ids {
        if let Some(node) = graph.nodes.get(pkg_id) {
            inv_roots.insert(node.manifest_dir.clone());
            inv_prefixes.push(format!("{}-", node.name));
            if node.crate_name != node.name {
                inv_prefixes.push(format!("{}-", node.crate_name));
            }
        }
    }

    if variant_out_dir.join("variant_manifest.json").is_file() {
        // The invalidated sidecars move aside to `STALE_DIR`, not away: a crate that then fails to build takes them
        // back (`settle_after_check`) instead of dropping out of the index. Their shards stay in place until a rebuilt
        // unit supersedes them, so the manifest a running server reads keeps naming files that exist.
        let stale = variant_out_dir.join(STALE_DIR);
        let _ = fs::create_dir_all(stale.join(".deps"));
        let ddir = variant_out_dir.join(".deps");
        if let Ok(entries) = fs::read_dir(&ddir) {
            for entry in entries.flatten() {
                let sp = entry.path();
                if sp.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let Ok(bytes) = fs::read(&sp) else { continue };
                let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else { continue };
                let Some(sr) = val.get("source_root").and_then(|v| v.as_str()) else { continue };
                let canon_sr = Path::new(sr).canonicalize().unwrap_or_else(|_| PathBuf::from(sr));
                if inv_roots.contains(&canon_sr) && fs::rename(&sp, stale.join(".deps").join(entry.file_name())).is_err() {
                    let _ = fs::remove_file(&sp);
                }
            }
        }
    }

    let cargo_prof = if profile_name == "release" { "release" } else { "debug" };
    for profile in [cargo_target_dir.join(cargo_prof), cargo_target_dir.join(&graph.effective_target).join(cargo_prof)] {
        // Cargo 1.100 stores each unit's fingerprint beside its outputs. Keep those outputs
        // and match the package directory exactly, including hyphens.
        let build = profile.join("build");
        for node in invalidated_pkg_ids.iter().filter_map(|id| graph.nodes.get(id)) {
            let package = build.join(&node.name);
            if package.parent() != Some(build.as_path()) || package.is_symlink() {
                continue;
            }
            let Ok(units) = fs::read_dir(package) else { continue };
            for unit in units.flatten() {
                if unit.file_type().is_ok_and(|t| t.is_dir()) && is_fingerprint_of(&unit.file_name().to_string_lossy(), "") {
                    let _ = fs::remove_dir_all(unit.path().join("fingerprint"));
                }
            }
        }
        let fp_dir = profile.join(".fingerprint");
        let Ok(entries) = fs::read_dir(fp_dir) else { continue };
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let s = fname.to_string_lossy();
            if inv_prefixes.iter().any(|pref| is_fingerprint_of(&s, pref)) {
                let p = entry.path();
                if p.is_dir() {
                    let _ = fs::remove_dir_all(&p);
                } else {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
}

/// Spreads invalidation along the graph; `reasons` gets why each package it adds is checked again.
pub(super) fn propagate_invalidation(graph: &ResolvedFeatureGraph, dirty: &mut HashSet<String>, feat_dirty: &mut HashSet<String>, reasons: &mut BTreeMap<String, String>) {
    // 1. Forward propagation for packages whose subfeatures could be toggled across a resolver v2 host/target split
    loop {
        let mut progressed = false;
        let mut current: Vec<String> = feat_dirty.iter().cloned().collect();
        current.sort();
        for pkg_id in current {
            let Some(node) = graph.nodes.get(&pkg_id) else { continue };
            for dep_id in &node.feature_activated_deps {
                if graph.active_ids.contains(dep_id) && feat_dirty.insert(dep_id.clone()) {
                    dirty.insert(dep_id.clone());
                    reasons.entry(dep_id.clone()).or_insert_with(|| format!("its features may be set by {}", short_id(&pkg_id)));
                    progressed = true;
                }
            }
        }
        if !progressed {
            break;
        }
    }

    // 2. Backward propagation through reverse dependencies to a fixed point
    loop {
        let mut progressed = false;
        for pkg_id in &graph.active_ids {
            if dirty.contains(pkg_id) {
                continue;
            }
            let Some(node) = graph.nodes.get(pkg_id) else { continue };
            let deps = if node.is_workspace_member { &node.all_deps } else { &node.normal_or_build_deps };
            if let Some(d) = deps.iter().find(|d| dirty.contains(*d)) {
                reasons.entry(pkg_id.clone()).or_insert_with(|| format!("depends on {}", short_id(d)));
                dirty.insert(pkg_id.clone());
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
}

/// Whether a Cargo `.fingerprint` entry is a unit of the package whose name is `prefix` without its `-`: the name, a dash
/// and a 16-digit hash. A prefix match took `tokio-macros-…` for `tokio`, `futures-core-…` for `futures` and
/// `regex-syntax-…` for `regex`, and Cargo checked those again too (prod-code #2101).
pub(super) fn is_fingerprint_of(entry: &str, prefix: &str) -> bool {
    entry.strip_prefix(prefix).is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// One line in the index log: how many packages a new variant took from earlier ones and how many Cargo checks again,
/// with the reasons of the first few; `RIDX_SEED_LOG=1` lists every one. A run that checks everything again shows why
/// (prod-code #2101: every dependency checked again on each reindex).
pub(super) fn report_seeding(s: &super::feature_graph::SeedSummary) {
    if s.seeded_pkg_ids.is_empty() && s.invalidated_pkg_ids.is_empty() {
        return;
    }
    eprintln!(
        "  Seeded         : {} packages from earlier variants, {} checked again, {} never indexed (left to Cargo)",
        s.seeded_pkg_ids.len(),
        s.invalidated_pkg_ids.len(),
        s.left_to_cargo
    );
    let all = std::env::var_os("RIDX_SEED_LOG").is_some_and(|v| v == "1");
    // The direct reasons first: the propagated ones follow from them.
    let mut rows: Vec<(&String, &String)> = s.reasons.iter().collect();
    rows.sort_by_key(|(_, why)| why.starts_with("depends on ") || why.starts_with("its features may be set by "));
    for (pkg, why) in rows.iter().take(if all { usize::MAX } else { 5 }) {
        eprintln!("    {}: {why}", short_id(pkg));
    }
    if !all && rows.len() > 5 {
        eprintln!("    … {} more (RIDX_SEED_LOG=1 lists them)", rows.len() - 5);
    }
}

/// `name@version` of a Cargo package id (`registry+https://…#name@1.2.3`, `path+file:///…/name#0.1.0`), for messages.
pub(super) fn short_id(pkg_id: &str) -> String {
    let tail = pkg_id.rsplit('#').next().unwrap_or(pkg_id);
    if tail.contains('@') {
        return tail.to_string();
    }
    let name = pkg_id.split('#').next().unwrap_or(pkg_id).trim_end_matches('/').rsplit('/').next().unwrap_or(pkg_id);
    format!("{name}@{tail}")
}

pub(super) fn copy_seeded_group(group: &[(PathBuf, PathBuf, serde_json::Value)], variant_out_dir: &Path, dst_deps: &Path, cargo_lock_hash: Option<&str>) -> bool {
    let mut copied_any = false;
    for (src_vdir, src_sidecar, mut val) in group.iter().cloned() {
        let is_dep = val.get("is_dependency").and_then(|v| v.as_bool()).unwrap_or(false);
        let Some(obj_str) = val.get("object_path").and_then(|v| v.as_str()).map(str::to_string) else { continue };
        let src_obj = PathBuf::from(&obj_str);
        if !src_obj.is_file() {
            return false;
        }
        // Replaced, not copied over: the variant seeded into may be the published one, a shard of the same name mapped by
        // a running server (`replace_file`). Shard and sidecar are both written before either is put in place, and one
        // not put in place has the package checked again, which sets its sidecars aside, rather than counted as seeded
        // (review of PR #23).
        let mut shard = None;
        if !is_dep {
            let Some(fname) = src_obj.file_name() else { continue };
            let dst_obj = variant_out_dir.join(fname);
            if src_vdir != variant_out_dir {
                let Ok(staged) = Staged::copy(&src_obj, &dst_obj) else { return false };
                shard = Some(staged);
            }
            val["object_path"] = serde_json::json!(dst_obj.display().to_string());
            if let Some(lh) = cargo_lock_hash {
                val["cargo_lock_hash"] = serde_json::json!(lh);
            }
        }
        let sidecar = match src_sidecar.file_name() {
            Some(sfname) => match serde_json::to_vec_pretty(&val).ok().and_then(|bytes| Staged::write(&dst_deps.join(sfname), &bytes).ok()) {
                Some(staged) => Some(staged),
                None => return false,
            },
            None => None,
        };
        if shard.is_some_and(|staged| staged.commit().is_err()) {
            return false;
        }
        if let Some(staged) = sidecar {
            if staged.commit().is_err() {
                return false;
            }
            copied_any = true;
        }
    }
    copied_any
}
