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

pub mod args;
pub mod config;
pub(crate) mod coverage;
pub(crate) mod cutoff;
pub mod graph;
pub(crate) mod interface;
mod kept;
pub(crate) mod unit_plan;
pub(crate) mod units;
pub(crate) mod views;

use super::manifest::{publish_manifest, ManifestParams};
use super::types::{IndexOptions, PublishedVariant};
use args::{recorded_incremental_dir, sanitize_compiler_args_for_direct};
use colored::*;
use config::{untracked_rs_files, verify_build_config_unchanged};
use graph::{build_workspace_dependency_graphs, topo_sort_crates, UnitOutcome};
use ridx_format::WorkspaceIndex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

pub type WorkspaceCrateEntry = (String, String, Vec<String>, HashMap<String, String>, HashMap<String, u64>, PathBuf);

/// The most workspace packages an edit may reach through their dependencies for the fast path to take it. Its units
/// compile several at once, and a dependent whose dependency's interface did not change is not compiled at all
/// (`cutoff`): an edit inside a function of a crate eleven packages use took 17 to 21 s under Cargo at a limit of 10.
const MAX_AFFECTED_PACKAGES: usize = 32;

/// The file of a variant directory listing, one canonical path per line, the `.rs` files a run found untracked and
/// already there at the published index (see [`config::untracked_rs_files`]).
const UNTRACKED_KNOWN: &str = "untracked_sources.txt";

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

    let (dep_shards, workspace_crates, aliases) = units::read_units(deps_dir, work_dir)?;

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

    // Each unit against the hashes it recorded itself: two units reading one file may have read two texts of it (a
    // unit left out behind a dependency with errors keeps the hashes of the text before).
    let mut modified_files = HashSet::new();
    let mut changed_units = HashSet::new();
    let mut all_checked_files = HashSet::new();
    let mut current: HashMap<String, Option<(u64, u64)>> = HashMap::new();
    for (target_id, _, _, _, file_hashes, _) in &workspace_crates {
        for (file_str, &recorded_hash) in file_hashes {
            all_checked_files.insert(file_str.clone());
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

    // Also include tracked workspace configuration files (Cargo.toml, build.rs, Cargo.lock, etc.) in all_checked_files
    let config_hashes = config::compute_workspace_config_hashes(work_dir);
    for rel_path in config_hashes.keys() {
        all_checked_files.insert(rel_path.clone());
        let full = work_dir.join(rel_path);
        all_checked_files.insert(full.display().to_string());
        if let Ok(canon) = full.canonicalize() {
            all_checked_files.insert(canon.display().to_string());
        }
    }

    // Check for untracked .rs files in crate target directories (src, tests, benches, examples, build.rs). Not in a
    // package that cannot build here: Cargo leaves its new file out as well.
    let not_built_here = coverage::not_built_here(&base_out_dir.join(coverage::NOT_BUILT_HERE));
    let known_file = variant_out_dir.join(UNTRACKED_KNOWN);
    let known_before: HashSet<String> = fs::read_to_string(&known_file).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default();
    let (mut known_now, mut walked) = (Vec::new(), HashSet::new());
    for (_, _, _, env_vars, _, _) in &workspace_crates {
        if let Some(mdir_str) = env_vars.get("CARGO_MANIFEST_DIR") {
            let crate_dir = Path::new(mdir_str);
            // Each unit of a package names its directory: walked once.
            if !walked.insert(crate_dir.to_path_buf()) || not_built_here.contains(&coverage::canonical(crate_dir)) {
                continue;
            }
            let found = untracked_rs_files(crate_dir, &all_checked_files, manifest_mtime, &known_before);
            if found.new.is_some() {
                return None;
            }
            known_now.extend(found.known);
        }
    }
    known_now.sort();
    known_now.dedup();
    if known_now.iter().cloned().collect::<HashSet<_>>() != known_before {
        let tmp = variant_out_dir.join(format!(".{UNTRACKED_KNOWN}.tmp.{}", std::process::id()));
        if fs::write(&tmp, known_now.iter().map(|f| format!("{f}\n")).collect::<String>()).is_err() || fs::rename(&tmp, &known_file).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }

    // Nothing to do when no source, no build configuration and no option changed since the published index: Zed reports
    // the whole tree changed after a rescan, and on BTCR each such report cost a full `cargo check` (~70 s, rustc and
    // ridx-driver at 1.5–3 GB) that rebuilt the same index.
    if modified_files.is_empty() && active_variant == variant_rel_dir {
        eprintln!("  {} index is up to date in {:.1} ms: no source or build configuration changed", "RIDX Success:".green().bold(), start.elapsed().as_secs_f64() * 1000.0);
        return Some(PublishedVariant { base_out_dir: base_out_dir.to_path_buf(), variant_out_dir: variant_out_dir.to_path_buf(), variant_id: variant_id.to_string() });
    }

    // Build dependency and reverse-dependency graphs among workspace targets
    let (dependencies_of, rdeps_of) = build_workspace_dependency_graphs(&workspace_crates);

    // Map target_ids back to workspace crate data
    let crate_map: HashMap<String, _> =
        workspace_crates.into_iter().map(|(tid, name, args, env_vars, file_hashes, path)| (tid, (name, args, env_vars, file_hashes, path))).collect();

    let initial_changed = changed_units;
    if initial_changed.is_empty() {
        eprintln!("[ridx-direct] fallback to Cargo: no workspace crate files modified");
        return None;
    }

    // Expand with reverse dependencies
    let mut affected_target_ids = initial_changed.clone();
    let mut queue: VecDeque<String> = initial_changed.iter().cloned().collect();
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
        if let Some((crate_name, args, ..)) = crate_map.get(tid) {
            let is_proc_macro = args.windows(2).any(|w| w[0] == "--crate-type" && w[1] == "proc-macro") || args.iter().any(|a| a == "--crate-type=proc-macro");
            if is_proc_macro {
                eprintln!("[ridx-direct] fallback to Cargo: affected crate '{crate_name}' is a proc-macro");
                return None;
            }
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

    // Prepare the private directory for direct build artifacts, and an incremental cache for a unit that has none of its
    // own under `target`
    let direct_dir = work_dir.join("target/ridx-direct");
    let direct_deps = direct_dir.join("deps");
    let direct_incr = direct_dir.join("incremental");
    // Kept from run to run: a unit rebuilt here before is named by the sidecars of its dependents (`--extern` into
    // this directory), and a run after one that rebuilt a dependency failed on its missing `.rmeta` and fell back to
    // Cargo (prod-code, issue #7). A unit rebuilt now overwrites its own.
    fs::create_dir_all(&direct_deps).ok()?;
    fs::create_dir_all(&direct_incr).ok()?;

    // The libraries whose metadata is here, compiled by an earlier run (their sidecar records this `--out-dir`) or by
    // this one: a unit compiled now takes them from here. A dependent left uncompiled still names Cargo's (cutoff).
    let direct_libs: std::sync::Mutex<HashSet<String>> = std::sync::Mutex::new(
        crate_map
            .iter()
            .filter(|(_, (_, args, ..))| is_lib(args) && args::recorded_out_dir(args) == Some(direct_deps.as_path()))
            .flat_map(|(tid, (name, _, env, ..))| lib_names(tid, name, env))
            .collect(),
    );
    let compiled = std::sync::atomic::AtomicUsize::new(0);

    let direct_lock_hash = super::feature_graph::compute_cargo_lock_hash(work_dir);
    let target_kinds_file = variant_out_dir.join("target_kinds.json");
    // Execute direct indexing on changed targets, each once its dependencies are built, several at once.
    let compile = |target_id: &str| -> UnitOutcome {
        let Some((crate_name, args, env_vars, _, sidecar)) = crate_map.get(target_id) else { return UnitOutcome::Failed };
        // Kept from the index of another configuration, behind a crate that did not build after a manifest or lock edit:
        // its arguments are that configuration's, and Cargo builds it (review of PR #24).
        if kept::is_kept(sidecar) {
            // Unless its package cannot build here: Cargo would leave it out again, and it keeps that index.
            if env_vars.get("CARGO_MANIFEST_DIR").is_some_and(|d| not_built_here.contains(&coverage::canonical(Path::new(d)))) {
                eprintln!("[ridx-direct] '{crate_name}' cannot build on this platform: it keeps the index of another configuration");
                return UnitOutcome::BuiltWithErrors;
            }
            // Or it needs features this configuration leaves off, and only a dependency changed: Cargo's check leaves
            // it out too (every save in the crate it uses went to Cargo, 20 to 45 s).
            if !initial_changed.contains(target_id) && kept::needs_features_off_here(target_id, &crate_map) {
                eprintln!("[ridx-direct] '{crate_name}' needs features this configuration leaves off: it keeps the index of another configuration");
                return UnitOutcome::BuiltWithErrors;
            }
            eprintln!("[ridx-direct] fallback to Cargo: '{crate_name}' was kept from the index of another configuration");
            return UnitOutcome::Failed;
        }
        // The unit goes on with the cache of its last compile, Cargo's after a Cargo index, which a Cargo run after this
        // one finds updated. rustc locks a session while it uses it and never rewrites a finished one. Starting from an
        // empty cache of the direct path's own, the first edit after a Cargo index recompiled every unit from nothing
        // (prod-code, issue #7).
        let incr = recorded_incremental_dir(args).filter(|dir| dir.starts_with(work_dir.join("target"))).unwrap_or(&direct_incr);
        let recompiled_crates = direct_libs.lock().unwrap().clone();
        let sanitized_args = sanitize_compiler_args_for_direct(args, &direct_deps, incr, &recompiled_crates);
        if sanitized_args.is_empty() {
            eprintln!("[ridx-direct] fallback to Cargo: empty sanitized args for '{crate_name}'");
            return UnitOutcome::Failed;
        }
        let mut cmd = Command::new(driver_bin);
        cmd.args(&sanitized_args);
        cmd.envs(crate::indexer::no_build::envs());
        cmd.current_dir(work_dir);
        cmd.env("RIDX_OUT_DIR", variant_out_dir);
        cmd.env("RIDX_CACHE_DIR", cache_dir);
        cmd.env("RIDX_WORKSPACE_ROOT", work_dir);
        if let Some(ref lh) = direct_lock_hash {
            cmd.env("RIDX_CARGO_LOCK_HASH", lh);
        }
        cmd.env("RUSTC_BOOTSTRAP", "1");
        if target_kinds_file.is_file() {
            cmd.env("RIDX_TARGET_KINDS_FILE", &target_kinds_file);
        }
        for (k, v) in env_vars {
            cmd.env(k, v);
        }
        if let Some(ld) = ld_path {
            for var in crate::indexer::cargo::library_path_vars() {
                cmd.env(var, ld);
            }
        }
        // Compared with its time after the compile, not with the clock: Linux stamps a file with a coarser clock.
        let written = || fs::metadata(sidecar).and_then(|m| m.modified()).ok();
        let (started, before) = (Instant::now(), written());
        let ok = cmd.status().is_ok_and(|s| s.success());
        eprintln!("[ridx-direct] compiled {target_id} in {:.1} s", started.elapsed().as_secs_f64());
        let outcome = if ok {
            UnitOutcome::Built
        } else if written().is_some_and(|t| Some(t) != before) {
            // The driver indexes a workspace crate the compiler stops on (`broken_crate`) and rewrites its sidecar
            // with the hashes of the text it read: the edit fixing it is seen as a change and compiled here too.
            // Cargo would stop on the same errors, after 36 to 40 s on prod-code's workspace (issue #7).
            eprintln!("[ridx-direct] {target_id} has errors: indexed as it is, its dependents keep their last index");
            UnitOutcome::BuiltWithErrors
        } else {
            eprintln!("[ridx-direct] fallback to Cargo: direct rustc execution failed for '{crate_name}'");
            return UnitOutcome::Failed;
        };
        units::refresh_aliases(sidecar, aliases.get(target_id).map_or(&[], Vec::as_slice));
        compiled.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if outcome == UnitOutcome::Built && is_lib(args) {
            direct_libs.lock().unwrap().extend(lib_names(target_id, crate_name, env_vars));
        }
        outcome
    };
    let cutoff = cutoff::Cutoff::new(&crate_map, &initial_changed, &dependencies_of, &rdeps_of, views::Records::new(&direct_dir), work_dir);
    // Units compiled before a fallback have their new hashes: a run stopped before Cargo is done would find them up to
    // date and never come back to the unit refused here (review of PR #24). The next run goes to Cargo.
    let fall_back = || {
        if compiled.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            mark_incomplete(base_out_dir);
        }
    };
    let Some(left_out) = graph::run_in_parallel(&sorted_target_ids, &dependencies_of, graph::direct_jobs(), |t| cutoff.visit(t, &compile)) else {
        fall_back();
        return None;
    };
    if !left_out.is_empty() {
        let mut left_out: Vec<String> = left_out.into_iter().collect();
        left_out.sort();
        eprintln!("[ridx-direct] not compiled, a dependency has errors: {}", left_out.join(", "));
    }

    let Ok(stats) = WorkspaceIndex::stats_at(variant_out_dir) else {
        fall_back();
        return None;
    };
    let manifest_file = base_out_dir.join("ridx_manifest.json");
    let deps_dir = variant_out_dir.join(".deps");
    let sysroot_cas_key = super::manifest::resolve_sysroot_cas_key(&deps_dir, &manifest_file, driver_bin, opts.target.as_deref());

    let prev_crate_features = fs::read(variant_out_dir.join("variant_manifest.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<ridx_format::VariantManifest>(&b).ok())
        .map(|m| m.crate_features)
        .unwrap_or_default();

    let params = ManifestParams {
        variant_id,
        variant_rel_dir,
        base_out_dir,
        variant_out_dir,
        manifest_file: &manifest_file,
        work_dir,
        manifest_path,
        profile_name,
        target: opts.target.clone(),
        features: opts.features.clone(),
        no_default_features: opts.no_default_features,
        all_features: opts.all_features,
        package: opts.package.clone(),
        stats: &stats,
        dep_shards: &dep_shards,
        sysroot_cas_key: sysroot_cas_key.as_deref(),
        cargo_lock_hash: direct_lock_hash.as_deref(),
        crate_features: &prev_crate_features,
        // Reached only from a complete index, and every unit still has its sidecar: rebuilt, or the last one of a unit
        // with errors or left out behind one, whose next change is compiled here too.
        complete: true,
    };

    if publish_manifest(params).is_err() {
        fall_back();
        return None;
    }

    let dur = start.elapsed().as_secs_f64() * 1000.0;
    let compiled = compiled.into_inner();
    eprintln!("  {} Direct fast-path indexing finished in {:.1} ms ({compiled} of {} affected units compiled)", "RIDX Success:".green().bold(), dur, sorted_target_ids.len());

    Some(PublishedVariant { base_out_dir: base_out_dir.to_path_buf(), variant_out_dir: variant_out_dir.to_path_buf(), variant_id: variant_id.to_string() })
}

/// Whether the unit compiled with `args` is a library (or another target), not a test harness.
fn is_lib(args: &[String]) -> bool {
    !args.iter().any(|a| a == "--test")
}

/// The names a library is passed under in `--extern` (crate and package name, with `-` or `_`), and its unit id.
fn lib_names(target_id: &str, name: &str, env: &HashMap<String, String>) -> Vec<String> {
    let mut names = vec![target_id.to_string(), name.to_string(), name.replace('-', "_")];
    if let Some(pkg) = env.get("CARGO_PKG_NAME") {
        names.extend([pkg.clone(), pkg.replace('-', "_")]);
    }
    names
}

/// Marks the published manifest as not complete, so the next run goes to Cargo.
fn mark_incomplete(base_out_dir: &Path) {
    let path = base_out_dir.join("ridx_manifest.json");
    let Some(mut m) = fs::read(&path).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { return };
    m["complete"] = serde_json::Value::Bool(false);
    if let Ok(bytes) = serde_json::to_vec_pretty(&m) {
        let _ = super::replace_file::write_replacing(&path, &bytes);
    }
}

/// The variant the published manifest names (`variants/<id>`), the index a server reads, and whether its check left
/// every target indexed (a manifest from before the flag counts as partial: one Cargo run settles it).
pub(crate) fn published_variant(base_out_dir: &Path) -> Option<(String, bool)> {
    let bytes = fs::read(base_out_dir.join("ridx_manifest.json")).ok()?;
    let m = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?;
    Some((m["variant_dir"].as_str().unwrap_or_default().to_string(), m["complete"].as_bool() == Some(true)))
}

#[cfg(test)]
mod tests;
