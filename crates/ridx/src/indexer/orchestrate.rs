/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Execution and orchestration of Cargo indexing with compiler driver wrapping.

use super::builder::{build_check_command, IndexBuilder};
use super::check::{Check, Ended};
use super::direct::{coverage::Selection, try_direct_crate_indexing};
use super::driver::find_driver_binary;
use super::last_good::{is_any_written, settle_after_check, Checked};
use super::manifest::{publish_manifest, ManifestParams};
use super::not_indexed::{Notes, Run};
use super::required_features::SkippedTargets;
use super::run_report::{print_end, Start};
use super::types::{IndexOptions, PublishedVariant};
use super::variant::compute_variant_id;
use colored::*;
use ridx_format::WorkspaceIndex;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

pub fn try_run_indexing(opts: IndexOptions) -> Result<PublishedVariant, String> {
    let cache_dir = opts.cache_dir.clone().unwrap_or_else(ridx_format::resolve_cache_dir);
    let published = run(opts, &cache_dir)?;
    super::unused::note_use(&published.base_out_dir, &published.variant_out_dir, &cache_dir);
    Ok(published)
}

fn run(opts: IndexOptions, cache_dir: &Path) -> Result<PublishedVariant, String> {
    let path = opts.path.clone();
    let out_dir_opt = opts.out_dir_opt.clone();
    let package = opts.package.clone();
    let release = opts.release;
    let features = opts.features.clone();
    let no_default_features = opts.no_default_features;
    let all_features = opts.all_features;
    let target = opts.target.clone();

    let (work_dir, manifest_path) = if path.is_file() {
        if path.file_name().and_then(|s| s.to_str()) != Some("Cargo.toml") {
            return Err(format!("target path {:?} is a file but not a Cargo.toml manifest.", path));
        }
        let canon = super::driver::canonical(&path).unwrap_or_else(|| path.to_path_buf());
        let dir = canon.parent().unwrap_or_else(|| Path::new("/")).to_path_buf();
        (dir, canon)
    } else if path.is_dir() {
        // Without Windows' `\\?\`: run in such a directory, Cargo names the members' sources by absolute paths, the
        // driver then records `src\lib.rs` with no package before it, and each run of the fast path went to Cargo.
        let canon = super::driver::canonical(&path).unwrap_or_else(|| path.to_path_buf());
        let manifest = canon.join("Cargo.toml");
        if !manifest.is_file() {
            return Err(format!("no Cargo.toml found in directory {:?}.", path));
        }
        (canon, manifest)
    } else {
        return Err(format!("path {:?} does not exist.", path));
    };

    let start = Instant::now();
    let base_out_dir = match out_dir_opt {
        Some(d) => {
            if d.is_absolute() {
                d
            } else {
                std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(d)
            }
        }
        None => work_dir.join("target/ridx"),
    };
    if let Err(e) = fs::create_dir_all(&base_out_dir) {
        return Err(format!("failed to create output directory {:?}: {e}", base_out_dir));
    }
    let base_out_dir = base_out_dir.canonicalize().unwrap_or(base_out_dir);
    // One run per index directory at a time, held until this function returns: two runs publishing into the same
    // variant (the server's reindex on a change and a manual `ridx index`, two editors on one project) overwrite each
    // other's shards and publish a manifest missing crates.
    let _index_lock = lock_index_dir(&base_out_dir)?;

    let driver_bin = match opts.driver_bin.clone() {
        Some(b) if b.is_file() => b,
        Some(_) => {
            return Err("could not find ridx-driver binary. Please build ridx-driver first (e.g. cargo build -p ridx-driver) or place it in PATH.".to_string());
        }
        None => match find_driver_binary() {
            Some(b) => b,
            None => {
                return Err("could not find ridx-driver binary. Please build ridx-driver first (e.g. cargo build -p ridx-driver) or place it in PATH.".to_string());
            }
        },
    };
    if let Some(missing) = super::cargo::missing_driver_toolchain() {
        return Err(missing);
    }

    let profile_name = if release { "release" } else { "dev" };
    let lock_at_start = super::feature_graph::compute_cargo_lock_hash(&work_dir);
    // With no build script run, a variant of its own: its recorded compiles name only stub macros.
    let variant_of_now = || {
        super::no_build::scoped(&compute_variant_id(profile_name, target.as_deref(), package.as_deref(), features.as_deref(), no_default_features, all_features, &manifest_path))
    };
    let variant_id = variant_of_now();

    let effective_target = target.clone().or_else(|| super::cargo::default_target(&work_dir));

    let variant_rel_dir = format!("variants/{}", variant_id);
    let variant_out_dir = base_out_dir.join(&variant_rel_dir);
    if let Err(e) = fs::create_dir_all(&variant_out_dir) {
        return Err(format!("failed to create variant directory {:?}: {e}", variant_out_dir));
    }
    let variant_out_dir = variant_out_dir.canonicalize().unwrap_or(variant_out_dir);

    // The variant active before this run: unaffected crates are seeded from here on feature switches,
    // and a crate that fails to build now keeps its shards from there.
    let active_before = fs::read(base_out_dir.join("ridx_manifest.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .filter(|m| m["driver_toolchain"].as_str() == super::cargo::driver_toolchain().as_deref())
        .and_then(|m| m["variant_dir"].as_str().map(|d| base_out_dir.join(d)))
        .filter(|d| d.is_dir());
    let previous_variant = active_before.clone().filter(|d| d != &variant_out_dir);

    let cargo_cache_id = super::feature_graph::compute_shared_cargo_cache_id(profile_name, effective_target.as_deref());
    let cargo_target_dir = work_dir.join("target/ridx_cargo").join(super::no_build::scoped(&cargo_cache_id));
    let _ = fs::create_dir_all(&cargo_target_dir);
    // Before this run takes anything from it: another run may look now for what nothing used. The index another state had
    // until now is used for the last time.
    if let Some(active) = &active_before {
        super::unused::note_use(&base_out_dir, active, cache_dir);
    }
    super::unused::note_use_of(&cargo_target_dir);

    Start { work_dir: &work_dir, manifest_path: &manifest_path, driver_bin: &driver_bin, variant_out_dir: &variant_out_dir, variant_id: &variant_id, profile_name }.print(&opts);
    let _ = fs::create_dir_all(cache_dir.join("objects"));

    let ld_path = super::cargo::compute_sysroot_ld_path();

    let deps_dir = variant_out_dir.join(".deps");
    if deps_dir.is_dir() {
        if let Some(res) = try_direct_crate_indexing(
            &deps_dir,
            &variant_out_dir,
            &base_out_dir,
            &work_dir,
            &manifest_path,
            &driver_bin,
            cache_dir,
            ld_path.as_deref(),
            &variant_id,
            &variant_rel_dir,
            profile_name,
            &opts,
            start,
        ) {
            return Ok(res);
        }
    }
    // What the fast path compiled before it gave up is not of the check: a target behind a feature counted as compiled.
    let check_started = SystemTime::now();

    // The source files there before Cargo starts: one that appears later (made, or moved in with its old time),
    // untracked when the check ends, may be a target the check did not see. Taken only here, so a save the fast path
    // indexes does not walk the workspace (review of PR #31).
    let sources_before = super::direct::untracked::snapshot(&work_dir);
    let configs_before = super::direct::config::compute_workspace_config_hashes(&work_dir);

    // Mitts may serve a unit from its cache without the driver: a macro built with its code run.
    let builder = if super::no_build::enabled() { IndexBuilder::Cargo } else { IndexBuilder::resolve(opts.builder) };

    let feature_graph = super::feature_graph::ResolvedFeatureGraph::resolve_with_builder(
        builder,
        &manifest_path,
        effective_target.as_deref(),
        package.as_deref(),
        features.as_deref(),
        no_default_features,
        all_features,
    );
    let initial_lock_hash = super::feature_graph::compute_cargo_lock_hash(&work_dir);
    // `cargo metadata` above writes Cargo.lock when an edited manifest changes it, and the variant is named by the lock:
    // the one named before stood for no state, and the next run computed another and built everything again (on a
    // large workspace, one edit of a member's dependencies made two new variants, a minute of Cargo each).
    let (variant_id, variant_rel_dir, variant_out_dir, previous_variant) = if initial_lock_hash != lock_at_start {
        let id = variant_of_now();
        let rel = format!("variants/{id}");
        let out = base_out_dir.join(&rel);
        fs::create_dir_all(&out).map_err(|e| format!("failed to create variant directory {out:?}: {e}"))?;
        // Created empty for the name before, or one of its own: only an empty one goes.
        let _ = fs::remove_dir(&variant_out_dir);
        eprintln!("  Active Variant : {} (Cargo.lock updated by the manifests)", id.cyan().bold());
        let out = out.canonicalize().unwrap_or(out);
        // The variant active before, also when it had the name before: a crate that fails now keeps its shards from
        // there (review of PR #23).
        let previous = active_before.filter(|d| d != &out);
        (id, rel, out, previous)
    } else {
        (variant_id, variant_rel_dir, variant_out_dir, previous_variant)
    };
    super::unfinished::Unfinished::builder_starts(&variant_out_dir);
    // Mitts compiles every unit again, and takes nothing over.
    let mut seeded = super::seeding::SeedSummary::default();
    if builder == IndexBuilder::Cargo {
        if let Some(ref fg) = feature_graph {
            seeded = super::seeding::seed_unaffected_and_prune_invalidated(
                fg,
                &base_out_dir,
                &variant_out_dir,
                previous_variant.as_deref(),
                &cargo_target_dir,
                profile_name,
                initial_lock_hash.as_deref(),
            );
            super::feature_seed::report_seeding(&seeded);
        } else {
            seeded.needs_all = super::seeding::start_without_graph(&variant_out_dir);
        }
    }
    let super::seeding::SeedSummary { taken, needs_all, .. } = seeded;

    eprintln!("  Action         : {} check with RUSTC_WRAPPER...", builder.as_str());

    let target_kinds_map = super::shards::extract_target_kinds(&manifest_path);
    let target_kinds_file = variant_out_dir.join("target_kinds.json");
    if let Ok(json) = serde_json::to_string(&target_kinds_map) {
        let _ = fs::write(&target_kinds_file, json);
    }

    // Held until every target is compiled.
    let turn = super::low_memory::Turn::wait();
    let (_, mut args, mut envs) =
        build_check_command(&opts, builder, &manifest_path, &work_dir, &driver_bin, &variant_out_dir, cache_dir, &cargo_target_dir, &target_kinds_file, ld_path.as_deref());
    envs.extend(turn.envs());
    envs.push((ridx_format::UNIT_ENV.to_string(), super::cargo::config_env_names(&work_dir).join(",")));
    let kept_files = super::kept_files::KeptFiles::new(builder, &cargo_target_dir, &base_out_dir, &work_dir);
    envs.extend(kept_files.envs());
    let notes = Notes::start(&variant_out_dir);
    envs.push(notes.env());

    let selection = Selection { features: features.as_deref(), no_default: no_default_features, all: all_features, target: target.as_deref() };
    let left_out = SkippedTargets::of(&manifest_path, selection);
    if let Some(note) = super::cargo::older_driver(left_out.rust_version.as_deref()) {
        eprintln!("  warning: {note}");
    }
    let check = Check { builder, envs: &envs, work_dir: &work_dir, cargo_lock_hash: initial_lock_hash.as_deref(), needs_all, capture: opts.capture_child_output };
    args.extend(check.any_rust_version());
    let Ended { ok, status, stderr_tail, began, units, .. } = check.run(&args, &variant_out_dir, &left_out.members)?;
    // It could not load the manifests, say: nothing was compiled, and the index stays as it was.
    let gave_up = !ok && units.is_none() && (builder == IndexBuilder::Cargo || feature_graph.is_none()) && !is_any_written(&variant_out_dir.join(".deps"), began);
    let failure = || match stderr_tail.as_str() {
        "" => format!("{} check exited with {status}", builder.as_str()),
        said => format!("{} check exited with {status}\n{said}", builder.as_str()),
    };
    if gave_up && !variant_has_shards(&variant_out_dir) {
        let _ = fs::remove_dir_all(&variant_out_dir);
        return Err(failure());
    }
    // Units rebuilt replace their earlier shards; a unit that did not build keeps the sidecars this run set aside, else
    // those of the variant active before. The crates that built are indexed even when another failed: publish them.
    kept_files.set_older_aside(&variant_out_dir);
    let stale = variant_out_dir.join(super::last_good::STALE_DIR);
    // Cargo names the units it has, also those it did not compile. Without that all that was taken over is as it was.
    let checked = Checked { ok, since: if units.is_some() { began } else { check_started }, units, taken };
    let older = settle_after_check(&variant_out_dir, &checked, &left_out, &stale, previous_variant.as_deref());
    let _ = fs::remove_dir_all(&stale);
    let stand_ins = super::stand_ins::active(&cargo_target_dir);
    if !stand_ins.is_empty() {
        eprintln!(
            "  warning: {} did not compile; the targets using it were indexed against an empty stand-in, and their uses of it are unresolved",
            stand_ins.iter().map(|c| format!("`{c}`")).collect::<Vec<_>>().join(", ")
        );
    }
    if !ok && !gave_up && variant_has_shards(&variant_out_dir) {
        eprintln!("  warning: {} check exited with {status}; publishing the crates that built", builder.as_str());
    } else if !ok {
        return Err(failure());
    }

    let told = left_out.index(&check, &manifest_path, &variant_out_dir, &checked, check_started, older);
    drop(turn);
    super::shared_cache::forget_lost(&variant_out_dir, cache_dir);

    let elapsed = start.elapsed();

    let stats = WorkspaceIndex::stats_at(&variant_out_dir).map_err(|e| format!("failed to open generated variant index {:?}: {e}", variant_out_dir))?;

    // Record build variant fingerprint manifest atomically in base_out_dir
    let manifest_file = base_out_dir.join("ridx_manifest.json");

    // Collect external dependency shards recorded by compiler driver
    let deps_dir = variant_out_dir.join(".deps");
    let (dep_shards, _ws_shards) = super::shards::collect_shards_from_deps_dir(&deps_dir);
    let final_lock_hash = super::feature_graph::compute_cargo_lock_hash(&work_dir).or(initial_lock_hash);
    let empty_features = std::collections::BTreeMap::new();
    let crate_features = feature_graph.as_ref().map(|fg| &fg.crate_features).unwrap_or(&empty_features);

    let sysroot_cas_key = super::manifest::resolve_sysroot_cas_key(&deps_dir, &manifest_file, &driver_bin, effective_target.as_deref());
    if let Some(key) = &sysroot_cas_key {
        super::shared_cache::make_library(key, &driver_bin, effective_target.as_deref(), cache_dir);
    }
    // A failed check that left every target indexed (some with errors, some with their last index) is complete too; the
    // packages it could not build go on record for the fast path, and after any other check none is.
    let not_built_here = base_out_dir.join(super::direct::coverage::NOT_BUILT_HERE);
    let _ = fs::remove_file(&not_built_here);
    super::direct::libraries::cargo_ran(&base_out_dir);
    let every_target_indexed =
        || super::direct::coverage::every_target_indexed(&manifest_path, &deps_dir, &work_dir, selection, &stand_ins, &not_built_here, |record| left_out.have_library(record));
    let complete = ok || (package.is_none() && every_target_indexed());
    let failed_scripts = checked.units.as_ref().map(|units| units.failed_scripts().clone()).unwrap_or_default();
    let of = |graph| Run {
        graph,
        package: package.as_deref(),
        failed_scripts: &failed_scripts,
        stand_ins: &stand_ins,
        is_told: ok || checked.units.is_some(),
        without_scripts: super::no_build::enabled(),
    };
    let not_indexed = feature_graph.as_ref().map(|graph| of(graph).not_indexed(&deps_dir, &notes));

    let compiled_with = (ok && package.is_none()).then_some(configs_before);

    publish_manifest(ManifestParams {
        variant_id: &variant_id,
        variant_rel_dir: &variant_rel_dir,
        base_out_dir: &base_out_dir,
        variant_out_dir: &variant_out_dir,
        manifest_file: &manifest_file,
        work_dir: &work_dir,
        manifest_path: &manifest_path,
        profile_name,
        target: effective_target,
        requested_target: target,
        features,
        no_default_features,
        all_features,
        package,
        stats: &stats,
        dep_shards: &dep_shards,
        sysroot_cas_key: sysroot_cas_key.as_deref(),
        cargo_lock_hash: final_lock_hash.as_deref(),
        crate_features,
        complete,
        not_indexed: not_indexed.as_deref(),
        compiled_with: compiled_with.as_ref(),
    })?;
    // The sources no unit compiled: an edit of one later is no change for the fast path.
    if complete {
        super::direct::untracked::record_after_cargo(&variant_out_dir, &base_out_dir, &work_dir, &sources_before);
    }
    // What the next edit's dependents are compared with on the fast path (prod-code, issue #7).
    super::direct::after_cargo::record(&variant_out_dir, &work_dir, check_started, ok, &told);
    kept_files.sweep(&variant_out_dir);
    super::unfinished::ended(&variant_out_dir);

    print_end(&stats, dep_shards.len(), elapsed, &variant_id);

    Ok(PublishedVariant { base_out_dir, variant_out_dir, variant_id })
}

/// Takes the exclusive lock of the index directory `base_out_dir` (`.index.lock`), waiting while another run
/// holds it. The lock is released when the returned file is dropped, or when the process exits.
pub(crate) fn lock_index_dir(base_out_dir: &Path) -> Result<fs::File, String> {
    let path = base_out_dir.join(".index.lock");
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path).map_err(|e| format!("failed to open {path:?}: {e}"))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            eprintln!("  Waiting for another indexing run of {} to finish…", base_out_dir.display());
            file.lock().map_err(|e| format!("failed to lock {path:?}: {e}"))?;
        }
        Err(fs::TryLockError::Error(e)) => return Err(format!("failed to lock {path:?}: {e}")),
    }
    Ok(file)
}

/// Whether the variant directory holds any shard.
pub(super) fn variant_has_shards(dir: &Path) -> bool {
    fs::read_dir(dir).into_iter().flatten().flatten().any(|e| e.path().extension().is_some_and(|x| x == "ridx"))
}

pub fn run_indexing(opts: IndexOptions) -> PublishedVariant {
    match try_run_indexing(opts) {
        Ok(pv) => pv,
        Err(e) => {
            eprintln!("{}: {e}", "Error".red().bold());
            #[cfg(not(test))]
            std::process::exit(1);
            #[cfg(test)]
            panic!("{e}");
        }
    }
}
