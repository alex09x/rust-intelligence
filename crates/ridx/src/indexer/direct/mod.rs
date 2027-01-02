/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Fast-path direct crate invocation bypassing Cargo orchestration on incremental edits.

pub(crate) mod after_cargo;
pub mod args;
mod compile;
pub mod config;
pub(crate) mod coverage;
pub(crate) mod cutoff;
pub(crate) mod for_session;
pub mod graph;
pub(crate) mod interface;
pub(crate) mod libraries;
mod messages;
pub(crate) mod states;
mod text_marks;
pub(crate) mod unit_interface;
pub(crate) mod unit_plan;
pub(crate) mod units;
pub(crate) mod untracked;
pub(crate) mod views;
pub(crate) mod waiting;

use super::manifest::{publish_manifest, ManifestParams};
use super::types::{IndexOptions, PublishedVariant};
use super::unfinished::{ended, Unfinished};
use colored::*;
use config::verify_build_config_unchanged;
use graph::{build_workspace_dependency_graphs, topo_sort_crates, UnitOutcome};
use ridx_format::WorkspaceIndex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub type WorkspaceCrateEntry = (String, String, Vec<String>, HashMap<String, String>, HashMap<String, u64>, PathBuf);

/// The most workspace packages an edit may reach through their dependencies for the fast path to take it. Its units
/// compile several at once, and a dependent whose dependency's interface did not change is not compiled at all
/// (`cutoff`): an edit inside a function of a crate eleven packages use took 17 to 21 s under Cargo at a limit of 10.
const MAX_AFFECTED_PACKAGES: usize = 32;

#[allow(clippy::too_many_arguments)]
pub fn try_direct_crate_indexing(
    deps_dir: &Path,
    variant_out_dir: &Path,
    base_out_dir: &Path,
    work_dir: &Path,
    manifest_path: &Path,
    driver_bin: &Path,
    cache_dir: &Path,
    ld_path: Option<&str>,
    variant_id: &str,
    variant_rel_dir: &str,
    profile_name: &str,
    opts: &IndexOptions,
    start: Instant,
) -> Option<PublishedVariant> {
    if !deps_dir.is_dir() {
        eprintln!("[ridx-direct] fallback to Cargo: deps directory missing (cold index)");
        return None;
    }

    let (dep_shards, workspace_crates, aliases) = units::read_all(variant_out_dir, work_dir)?;

    if workspace_crates.is_empty() {
        eprintln!("[ridx-direct] fallback to Cargo: no workspace crates found in .deps");
        return None;
    }

    // Verify build configuration (Cargo.toml, Cargo.lock, build.rs, options) is unchanged
    let manifest_mtime = verify_build_config_unchanged(work_dir, base_out_dir, opts)?;
    // A crate that failed in the last check without a sidecar here is neither rebuilt nor seen as changed: it would stay
    // out of the index for good (review of 3690a98d). Only Cargo builds it. A check is complete when it left every
    // target with its index, built or not (see [`coverage`]).
    let (active_variant, complete) = published_variant(base_out_dir)?;
    if !complete {
        eprintln!("[ridx-direct] fallback to Cargo: the last check left a target without an index");
        return None;
    }
    let left = Unfinished::of(variant_out_dir).unwrap_or_default();
    if left.by_builder {
        eprintln!("[ridx-direct] fallback to Cargo: the last run was stopped before it ended");
        return None;
    }
    if let Some(why) = libraries::asked_for_cargo(base_out_dir) {
        eprintln!("[ridx-direct] fallback to Cargo: {why}");
        return None;
    }
    if let Some(gone) = super::shared_cache::lost(&dep_shards, cache_dir) {
        eprintln!("[ridx-direct] fallback to Cargo: the index of '{}' is gone from the shared cache", gone.name);
        return None;
    }
    let waiting = waiting::Waiting::read(variant_out_dir);
    if let Some(file) = waiting.changed() {
        eprintln!("[ridx-direct] fallback to Cargo: {} changed, and only targets that did not compile have it", file.display());
        return None;
    }

    // Each unit against the hashes it recorded itself: two units reading one file may have read two texts of it (a
    // unit left out behind a dependency with errors keeps the hashes of the text before).
    let mut modified_files = HashSet::new();
    let mut changed_units = HashSet::new();
    let mut all_checked_files = HashSet::new();
    let mut current: HashMap<String, Option<(u64, u64)>> = HashMap::new();
    for (target_id, _, _, _, file_hashes, sidecar) in &workspace_crates {
        let kept = !waiting.is_empty() && units::is_kept(sidecar);
        for (file_str, &recorded_hash) in file_hashes {
            all_checked_files.insert(file_str.clone());
            // Cargo could not compile the unit with this text.
            if kept && waiting.saw(&work_dir.join(file_str)) {
                continue;
            }
            // An own source without a hash is a change: not read, whatever the path holds now (review of 49a03585).
            if recorded_hash == units::UNRECORDED {
                modified_files.insert(file_str.clone());
                changed_units.insert(target_id.clone());
                continue;
            }
            let now = *current.entry(file_str.clone()).or_insert_with(|| fs::read(work_dir.join(file_str)).ok().map(|b| units::source_hashes(&b)));
            if !now.is_some_and(|now| units::hash_matches(now, recorded_hash)) {
                modified_files.insert(file_str.clone());
                changed_units.insert(target_id.clone());
            }
        }
    }

    let is_gone = |unit: &&WorkspaceCrateEntry| changed_units.contains(&unit.0) && coverage::crate_root(&unit.2, work_dir).is_some_and(|root| !root.exists());
    if let Some((_, name, ..)) = workspace_crates.iter().find(is_gone) {
        eprintln!("[ridx-direct] fallback to Cargo: the file of '{name}' is gone");
        return None;
    }

    // Also include tracked workspace configuration files (Cargo.toml, build.rs, Cargo.lock, etc.) in all_checked_files
    untracked::add_config_files(&mut all_checked_files, work_dir);

    // Check for untracked .rs files in crate target directories (src, tests, benches, examples, build.rs). Not in a
    // package that cannot build here: Cargo leaves its new file out as well. One that no unit compiled at the index
    // (a module behind a `cfg`) is no change; a new one may be a new target.
    let not_built_here = coverage::not_built_here(&base_out_dir.join(coverage::NOT_BUILT_HERE));
    let known_before = untracked::read_known(variant_out_dir);
    let (known_now, new) = untracked::walk(work_dir, &workspace_crates, &all_checked_files, &not_built_here, manifest_mtime, known_before.as_ref());
    if new.is_some() {
        return None;
    }
    if known_before.as_ref() != Some(&known_now) {
        untracked::write_known(variant_out_dir, &known_now);
    }
    // A text the compiler could not read was no change of its unit's index. Taken back, it is none now, and what the unit
    // depends on may have changed meanwhile.
    let direct_dir = work_dir.join("target/ridx-direct");
    let records = views::Records::new(&direct_dir);
    let unread = records.unread();
    let taken_back: HashSet<String> = workspace_crates.iter().map(|unit| &unit.0).filter(|unit| unread.contains(*unit) && !changed_units.contains(*unit)).cloned().collect();
    let compiled_before = |sidecar: &Path| units::read_record(sidecar).is_some_and(|record| !units::has_errors(&record));
    let is_waited_for = |(unit, _, _, env, _, sidecar): &&WorkspaceCrateEntry| {
        taken_back.contains(unit) && waiting.are_for(env.get("CARGO_MANIFEST_DIR"), sidecar, true) && compiled_before(sidecar)
    };
    if let Some((_, name, ..)) = workspace_crates.iter().find(is_waited_for) {
        eprintln!("[ridx-direct] fallback to Cargo: '{name}' can be read again, and a target behind features waits for it");
        return None;
    }

    // Nothing to do when no source, no build configuration and no option changed since the published index: Zed reports
    // the whole tree changed after a rescan, and each such report cost a full `cargo check` (~70 s, rustc and ridx-driver
    // at 1.5–3 GB) that rebuilt the same index.
    if modified_files.is_empty() && taken_back.is_empty() && left.units.is_empty() && active_variant == variant_rel_dir {
        super::shared_cache::restore_library(base_out_dir, driver_bin, cache_dir);
        eprintln!("  {} index is up to date in {:.1} ms: no source or build configuration changed", "RIDX Success:".green().bold(), start.elapsed().as_secs_f64() * 1000.0);
        return Some(PublishedVariant { base_out_dir: base_out_dir.to_path_buf(), variant_out_dir: variant_out_dir.to_path_buf(), variant_id: variant_id.to_string() });
    }

    // Build dependency and reverse-dependency graphs among workspace targets
    let (dependencies_of, rdeps_of) = build_workspace_dependency_graphs(&workspace_crates);

    // Map target_ids back to workspace crate data
    let crate_map: HashMap<String, _> =
        workspace_crates.into_iter().map(|(tid, name, args, env_vars, file_hashes, path)| (tid, (name, args, env_vars, file_hashes, path))).collect();

    // Expand with reverse dependencies
    let mut affected_target_ids: HashSet<String> = changed_units.union(&taken_back).cloned().collect();
    // What the last run did not come to is compared again with the crates it uses.
    let is_left = !left.units.is_empty();
    affected_target_ids.extend(left.units.into_iter().filter(|unit| crate_map.contains_key(unit)));
    if affected_target_ids.is_empty() {
        eprintln!("[ridx-direct] fallback to Cargo: no workspace crate files modified");
        return None;
    }
    let mut queue: VecDeque<String> = affected_target_ids.iter().cloned().collect();
    while let Some(tid) = queue.pop_front() {
        if let Some(rdeps) = rdeps_of.get(&tid) {
            for rdep in rdeps {
                if affected_target_ids.insert(rdep.clone()) {
                    queue.push_back(rdep.clone());
                }
            }
        }
    }

    // Collect distinct affected package names
    let affected_packages: HashSet<String> =
        affected_target_ids.iter().filter_map(|tid| crate_map.get(tid).map(|(name, _, env, ..)| env.get("CARGO_PKG_NAME").cloned().unwrap_or_else(|| name.clone()))).collect();

    // Proc-macro crates produce dynamic libraries needed at compile time by downstream crates.
    // Direct indexing compiles with --emit=metadata which only produces .rmeta, causing downstream
    // compilation to fail if a proc-macro was modified or recompiled.
    for tid in &affected_target_ids {
        if let Some((crate_name, ..)) = crate_map.get(tid).filter(|unit| libraries::is_proc_macro(&unit.1)) {
            eprintln!("[ridx-direct] fallback to Cargo: affected crate '{crate_name}' is a proc-macro");
            return None;
        }
    }

    // Past this many workspace packages, Cargo orchestrates.
    if affected_packages.len() > MAX_AFFECTED_PACKAGES {
        eprintln!("[ridx-direct] fallback to Cargo: too many affected packages ({} > {MAX_AFFECTED_PACKAGES}: {:?})", affected_packages.len(), affected_packages);
        return None;
    }

    // Topological sort of affected targets (dependencies before dependents)
    let sorted_target_ids = match topo_sort_crates(&affected_target_ids, &dependencies_of) {
        Some(s) => s,
        None => {
            eprintln!("[ridx-direct] fallback to Cargo: cyclic or unresolvable dependencies among affected targets");
            return None;
        }
    };

    // Kept from run to run: a unit rebuilt here before is named by the sidecars of its dependents (`--extern` into
    // `deps`), and a run after one that rebuilt a dependency failed on its missing `.rmeta` and fell back to Cargo
    // (prod-code, issue #7). A unit rebuilt now overwrites its own.
    for dir in ["deps", "incremental"] {
        fs::create_dir_all(direct_dir.join(dir)).ok()?;
    }
    let lock_hash = super::feature_graph::compute_cargo_lock_hash(work_dir);
    let turn = super::low_memory::Turn::wait();
    let compiler = compile::Compiler {
        units: &crate_map,
        aliases: &aliases,
        driver: driver_bin,
        ld_path,
        work_dir,
        direct_dir: &direct_dir,
        variant_out_dir,
        cache_dir,
        lock_hash: lock_hash.as_deref(),
        waiting: &waiting,
        was_unread: unread,
        turn: &turn,
        compiled: Default::default(),
        printed: Default::default(),
    };
    let cutoff = cutoff::Cutoff::new(cutoff::Run {
        units: &crate_map,
        aliases: &aliases,
        changed: &changed_units,
        dependencies_of: &dependencies_of,
        records,
        work_dir,
        variant: variant_id,
        not_built_here: &not_built_here,
    });
    let mut at = Unfinished { by_builder: false, units: sorted_target_ids.clone() };
    at.note(variant_out_dir);
    // Each affected target once its dependencies are done, several at once.
    let ran = graph::run_in_parallel(&sorted_target_ids, &dependencies_of, graph::direct_jobs(), |unit| cutoff.visit(unit, &|unit, here| compiler.compile(unit, here)));
    // Also of a run that ends here: the builder's may take such a unit over as it is.
    cutoff.join();
    let compiled = compiler.compiled.into_inner();
    drop(turn);
    // Units compiled before a fallback have their new hashes: a run stopped before Cargo is done would find them up to
    // date and never come back to the unit refused here (review of PR #24). The next run goes to Cargo.
    let mut fall_back = || {
        if compiled > 0 || is_left {
            at.by_builder = true;
            at.note(variant_out_dir);
        } else {
            ended(variant_out_dir);
        }
    };
    if !ran {
        fall_back();
        return None;
    }
    cutoff.finish();

    let Ok(stats) = WorkspaceIndex::stats_at(variant_out_dir) else {
        fall_back();
        return None;
    };
    let manifest_file = base_out_dir.join("ridx_manifest.json");
    let deps_dir = variant_out_dir.join(".deps");
    let previous = fs::read(variant_out_dir.join("variant_manifest.json")).ok().and_then(|b| serde_json::from_slice::<ridx_format::VariantManifest>(&b).ok());
    // The variant's name holds the target built for: it is the one of its last run.
    let target = opts.target.clone().or_else(|| previous.as_ref()?.target.clone());
    let sysroot_cas_key = super::manifest::resolve_sysroot_cas_key(&deps_dir, &manifest_file, driver_bin, target.as_deref());
    if let Some(key) = &sysroot_cas_key {
        super::shared_cache::make_library(key, driver_bin, target.as_deref(), cache_dir);
    }
    let (prev_crate_features, not_indexed, compiled_with) = previous.map(|m| (m.crate_features, m.not_indexed, m.all_compiled.then_some(m.config_hashes))).unwrap_or_default();

    let params = ManifestParams {
        variant_id,
        variant_rel_dir,
        base_out_dir,
        variant_out_dir,
        manifest_file: &manifest_file,
        work_dir,
        manifest_path,
        profile_name,
        target,
        requested_target: opts.target.clone(),
        features: opts.features.clone(),
        no_default_features: opts.no_default_features,
        all_features: opts.all_features,
        package: opts.package.clone(),
        stats: &stats,
        dep_shards: &dep_shards,
        sysroot_cas_key: sysroot_cas_key.as_deref(),
        cargo_lock_hash: lock_hash.as_deref(),
        crate_features: &prev_crate_features,
        // Reached only from a complete index, and every unit still has its sidecar: rebuilt, or the last one of a unit
        // with errors or left out behind one, whose next change is compiled here too.
        complete: true,
        // Nor did a target get its first index here.
        not_indexed: not_indexed.as_deref(),
        // What is compiled here has the names of that run.
        compiled_with: compiled_with.as_ref(),
    };

    if publish_manifest(params).is_err() {
        fall_back();
        return None;
    }
    ended(variant_out_dir);

    let dur = start.elapsed().as_secs_f64() * 1000.0;
    eprintln!("  {} Direct fast-path indexing finished in {:.1} ms ({compiled} of {} affected units compiled)", "RIDX Success:".green().bold(), dur, sorted_target_ids.len());

    Some(PublishedVariant { base_out_dir: base_out_dir.to_path_buf(), variant_out_dir: variant_out_dir.to_path_buf(), variant_id: variant_id.to_string() })
}

/// The variant the published manifest names (`variants/<id>`), the index a server reads, and whether its check left
/// every target indexed (a manifest from before the flag counts as partial: one Cargo run settles it).
pub(crate) fn published_variant(base_out_dir: &Path) -> Option<(String, bool)> {
    let bytes = fs::read(base_out_dir.join("ridx_manifest.json")).ok()?;
    let m = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?;
    Some((m["variant_dir"].as_str().unwrap_or_default().to_string(), m["complete"].as_bool() == Some(true)))
}

#[cfg(test)]
mod broken_tests;
#[cfg(test)]
mod tests;
