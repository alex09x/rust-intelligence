/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Taking over from earlier variants what a new one shares with them, and having Cargo check the rest again.

use super::extra_dependencies::is_guest;
use super::extra_libraries::Behind;
use super::feature_graph::{ResolvedFeatureGraph, ResolvedPackageNode};
use super::feature_seed::{copy_seeded_group, propagate_invalidation, prune_invalidated_artifacts};
use super::last_good::{pick_sidecars, run_of, set_aside};
use super::orchestrate::variant_has_shards;
use super::unfinished::HalfDone;
use super::variant_states::{Candidate, Earlier, Variants};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct SeedSummary {
    pub seeded_pkg_ids: HashSet<String>,
    pub invalidated_pkg_ids: HashSet<String>,
    /// Source files read from disk to check the candidate sidecars.
    pub source_reads: usize,
    /// Candidate sidecars checked against the resolved graph.
    pub sidecar_checks: usize,
    /// Why each invalidated package is checked again.
    pub reasons: BTreeMap<String, String>,
    /// Packages of the graph no earlier variant indexed, neither seeded nor invalidated: Cargo builds them if it needs to.
    pub left_to_cargo: usize,
    /// The sidecars taken over from another variant, each with that variant.
    pub taken: HashMap<PathBuf, PathBuf>,
    /// Whether the index has nothing yet, and nothing says which packages changed: it needs every unit from the driver.
    pub needs_all: bool,
}

/// Readies a variant for a check without the graph that says which packages changed (`cargo metadata` failed), and says
/// whether the index needs every unit from the driver: it has none, or those of Mitts, which Cargo would add its own to.
pub(super) fn start_without_graph(variant_out_dir: &Path) -> bool {
    let of_mitts = pick_sidecars(variant_out_dir, |record| run_of(record).is_some());
    set_aside(variant_out_dir, &of_mitts);
    !of_mitts.is_empty() || !variant_has_shards(variant_out_dir)
}

/// Seeds unaffected workspace shards and `.deps` sidecars into `variant_out_dir` from existing
/// variants in `base_out_dir/variants/`, propagating invalidation along reverse dependency edges,
/// and purges Cargo `.fingerprint` entries for invalidated packages so `RUSTC_WRAPPER` runs on them.
pub fn seed_unaffected_and_prune_invalidated(
    graph: &ResolvedFeatureGraph,
    base_out_dir: &Path,
    variant_out_dir: &Path,
    previous_variant: Option<&Path>,
    cargo_target_dir: &Path,
    profile_name: &str,
    cargo_lock_hash: Option<&str>,
) -> SeedSummary {
    let mut cand_dirs: Vec<PathBuf> = Vec::new();
    if variant_out_dir.join(".deps").is_dir() && variant_out_dir.join("variant_manifest.json").is_file() {
        cand_dirs.push(variant_out_dir.to_path_buf());
    }
    if let Some(prev) = previous_variant {
        if prev.is_dir() && !cand_dirs.contains(&prev.to_path_buf()) {
            cand_dirs.push(prev.to_path_buf());
        }
    }
    if let Ok(rd) = fs::read_dir(base_out_dir.join("variants")) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() && p.join("variant_manifest.json").is_file() && !cand_dirs.contains(&p) {
                cand_dirs.push(p);
            }
        }
    }

    // Index candidate sidecars by canonical `source_root`
    let mut sidecars_by_root: HashMap<PathBuf, Vec<Candidate>> = HashMap::new();
    let mut vm_by_vdir: HashMap<PathBuf, Earlier> = HashMap::new();
    // What Mitts compiled is no start for Cargo, which names the units otherwise: each crate was in the index twice.
    let mut of_mitts: HashSet<PathBuf> = HashSet::new();
    let mut of_mitts_here = Vec::new();
    let driver = super::cargo::driver_toolchain();
    for vdir in &cand_dirs {
        let Ok(vm_bytes) = fs::read(vdir.join("variant_manifest.json")) else { continue };
        let Ok(vm) = serde_json::from_slice::<ridx_format::VariantManifest>(&vm_bytes) else { continue };
        let text = serde_json::from_slice(&vm_bytes).unwrap_or_default();
        if vm.driver_toolchain != driver
            || vm.profile != profile_name
            || vm.format_version != ridx_format::CURRENT_FORMAT_VERSION
            || vm.extractor_revision != ridx_format::EXTRACTOR_REVISION
        {
            continue;
        }
        if vm.target.as_deref().is_some_and(|t| !t.is_empty() && t != "host" && t != graph.effective_target) {
            continue;
        }
        let ddir = vdir.join(".deps");
        let Ok(entries) = fs::read_dir(&ddir) else { continue };
        vm_by_vdir.insert(vdir.clone(), (vm, text));
        let half_done = HalfDone::of(vdir);
        for entry in entries.flatten() {
            let sp = entry.path();
            if sp.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Ok(bytes) = fs::read(&sp) else { continue };
            let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else { continue };
            // Those of targets behind features are taken over with these.
            if half_done.has(&val) || is_guest(&val) {
                continue;
            }
            let Some(sr) = val.get("source_root").and_then(|v| v.as_str()) else { continue };
            let canon_sr = Path::new(sr).canonicalize().unwrap_or_else(|_| PathBuf::from(sr));
            if run_of(&val).is_some() {
                of_mitts.insert(canon_sr);
                of_mitts_here.extend((vdir == variant_out_dir).then_some(sp));
                continue;
            }
            sidecars_by_root.entry(canon_sr).or_default().push((vdir.clone(), sp, val));
        }
    }
    set_aside(variant_out_dir, &of_mitts_here);

    // The variant each package is taken from.
    let mut matched: HashMap<&str, PathBuf> = HashMap::new();
    let mut dirty: HashSet<String> = HashSet::new();
    let mut feat_dirty: HashSet<String> = HashSet::new();
    let mut reasons: BTreeMap<String, String> = BTreeMap::new();
    let mut unindexed: HashSet<String> = HashSet::new();

    // Without any earlier variant to read, a package without a sidecar says nothing about what Cargo built: the target
    // directory may hold it fresh from another output directory, and the driver must run on it (review of #13).
    let history = !vm_by_vdir.is_empty();
    let mut earlier = Variants::new(graph, vm_by_vdir, sidecars_by_root);
    for pkg_id in &graph.active_ids {
        let Some(node) = graph.nodes.get(pkg_id) else { continue };
        let Some(variants) = earlier.of(node) else {
            let of_mitts = of_mitts.contains(&node.manifest_dir);
            if history && !node.is_workspace_member && !of_mitts {
                // No earlier variant indexed this dependency: `cargo metadata` resolves packages `cargo check` never
                // compiles (another platform's, one only a target not checked uses), so it has no sidecar in any of them.
                // Invalidating it invalidated everything depending on it, and pruning by name the fingerprints of another
                // version of it, on every new variant (prod-code #2101: 47 of tokio's 160 packages each time Cargo.lock
                // changed). Cargo compiles it if it is new, and the crates depending on it, whose manifest changed too.
                unindexed.insert(pkg_id.clone());
                continue;
            }
            // A workspace member is always checked, so one without a sidecar is new: everything it reaches may change.
            dirty.insert(pkg_id.clone());
            feat_dirty.insert(pkg_id.clone());
            let why = match (of_mitts, history) {
                (true, _) => "it was indexed with Mitts",
                (_, true) => "no earlier variant indexed this workspace member",
                _ => "no earlier variant to take it from",
            };
            reasons.insert(pkg_id.clone(), why.into());
            continue;
        };
        let mut any_feats_matched = false;
        let mut is_gone = false;
        let chosen = variants.into_iter().find(|variant| {
            let fit = earlier.fit(variant, node);
            any_feats_matched |= fit.has_features;
            is_gone |= fit.is_gone;
            fit.is_same
        });
        if let Some(variant) = chosen {
            matched.insert(pkg_id, variant);
        } else {
            dirty.insert(pkg_id.clone());
            if !any_feats_matched {
                feat_dirty.insert(pkg_id.clone());
            }
            let why = match any_feats_matched {
                _ if is_gone => "its index is gone from the shared cache",
                true => "its sources or build differ from every earlier index",
                false => "its features differ from every earlier index",
            };
            reasons.insert(pkg_id.clone(), why.into());
        }
    }

    propagate_invalidation(graph, &mut dirty, &mut feat_dirty, &mut reasons);
    // All that is left has its text in one of the variants, but not always in one that had the crates it uses as they are.
    let is_left = |node: &&ResolvedPackageNode| node.is_workspace_member && !dirty.contains(&node.id);
    let left: Vec<&ResolvedPackageNode> = graph.active_ids.iter().filter_map(|id| graph.nodes.get(id)).filter(is_left).collect();
    for node in left {
        if let Some(variant) = earlier.pick(node) {
            matched.insert(&node.id, variant);
        } else {
            dirty.insert(node.id.clone());
            reasons.insert(node.id.clone(), "every earlier index has it with another text of a crate it depends on".into());
        }
    }
    propagate_invalidation(graph, &mut dirty, &mut feat_dirty, &mut reasons);

    // A target behind features that was compiled against another text of a library only such targets use waits beside the
    // index for its own check, like one that did not compile. All are told before the first record is copied.
    let mut behind: HashMap<&Path, Behind> = HashMap::new();
    let mut waiting: HashSet<PathBuf> = HashSet::new();
    for (node, variant) in matched.iter().filter_map(|(id, variant)| Some((graph.nodes.get(*id)?, variant))) {
        let behind = behind.entry(variant).or_insert_with(|| Behind::new(variant));
        waiting.extend(earlier.group(variant, node).filter(|(.., record)| behind.has(record)).map(|(_, sidecar, _)| sidecar.clone()));
    }

    let dst_deps = variant_out_dir.join(".deps");
    let _ = fs::create_dir_all(&dst_deps);
    let mut summary = SeedSummary { source_reads: earlier.reads(), sidecar_checks: earlier.checks, ..SeedSummary::default() };

    summary.left_to_cargo = unindexed.len();
    for pkg_id in &graph.active_ids {
        if unindexed.contains(pkg_id) {
            continue;
        }
        if dirty.contains(pkg_id) {
            summary.invalidated_pkg_ids.insert(pkg_id.clone());
            continue;
        }
        let Some((node, variant)) = graph.nodes.get(pkg_id).zip(matched.get(pkg_id.as_str())) else {
            summary.invalidated_pkg_ids.insert(pkg_id.clone());
            continue;
        };
        let is_taken = variant != variant_out_dir;
        // What this variant has of a package taken from another one is of another text, and may have other names.
        let own = earlier.group(variant_out_dir, node).map(|(_, sidecar, _)| sidecar).filter(|sidecar| is_taken || waiting.contains(*sidecar));
        set_aside(variant_out_dir, &own.cloned().collect::<Vec<_>>());
        let group: Vec<Candidate> = earlier.group(variant, node).filter(|(_, sidecar, _)| !waiting.contains(sidecar)).cloned().collect();
        if copy_seeded_group(&group, variant_out_dir, &dst_deps, cargo_lock_hash) {
            summary.seeded_pkg_ids.insert(pkg_id.clone());
            let taken = group.iter().filter(|_| is_taken);
            summary.taken.extend(taken.filter_map(|(variant, sidecar, _)| Some((dst_deps.join(sidecar.file_name()?), variant.clone()))));
        } else {
            let why = if group.is_empty() { "a library that only targets behind features use differs from every earlier index" } else { "its shard could not be copied" };
            reasons.insert(pkg_id.clone(), why.into());
            summary.invalidated_pkg_ids.insert(pkg_id.clone());
        }
    }

    // A package left to Cargo still loses its own fingerprint, so that one Cargo holds fresh with no sidecar in any
    // variant (variants removed, the target directory shared) is compiled by the driver; a no-op when it never was.
    // Not when another package of the graph has its name: Cargo's entries do not say the version, and removing those of
    // a `hashbrown` that was compiled for a `hashbrown` that never is checked it and its dependents again (#2101). The
    // names compare with `-` and `_` alike, as pruning takes both spellings (review of #13: `foo-bar` and `foo_bar`).
    let norm = |n: &ResolvedPackageNode| n.name.replace('-', "_");
    let mut prune = summary.invalidated_pkg_ids.clone();
    prune.extend(
        unindexed
            .iter()
            .filter(|id| {
                let Some(name) = graph.nodes.get(*id).map(norm) else { return false };
                graph.nodes.values().filter(|n| norm(n) == name).count() == 1
            })
            .cloned(),
    );
    prune_invalidated_artifacts(graph, &prune, variant_out_dir, cargo_target_dir, profile_name);
    reasons.retain(|k, _| summary.invalidated_pkg_ids.contains(k));
    summary.reasons = reasons;
    summary
}
