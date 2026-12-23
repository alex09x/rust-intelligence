/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

pub(super) fn build_workspace_crate_index(tcx: TyCtxt<'_>, ctx: CrateIndexBuildContext<'_>) {
    let CrateIndexBuildContext {
        start,
        local_stable_crate_id,
        caught_panics,
        crate_name,
        crate_version,
        manifest_dir,
        suffix,
        unit_key,
        deps_dir,
        dep_keys_or_names,
        extern_units,
        krate_to_unit,
        out_dir,
        cache_dir: _,
        driver_hash: _,
        compiler_args,
        crate_cfg,
    } = ctx;
    // Workspace crate: write to out_dir
    if let Err(e) = fs::create_dir_all(out_dir) {
        eprintln!("ridx-driver: failed to create out_dir {:?}: {e}", out_dir);
        return;
    }

    let out_file_path = out_dir.join(format!("{crate_name}{suffix}.ridx"));
    let file_hashes = collect_file_hashes(tcx, None, manifest_dir.as_deref());
    let snapshot = format!("{:016x}", ridx_format::compute_source_snapshot_digest(&file_hashes));
    // The index of a compile that ended in errors is not taken again for the same text: what stopped the compiler may not
    // be in the text (a library whose file was gone, a variable that was not set). One written without errors stays when
    // the same text has some.
    let generation = if tcx.dcx().has_errors_excluding_lint_errors().is_some() { format!("{snapshot}-errors") } else { snapshot.clone() };
    let cargo_lock_hash = crate::cfg_extract::resolve_workspace_cargo_lock_hash(manifest_dir.as_deref());

    let need_exprty = crate::expr_ty_dump::dump_enabled() && !crate::expr_ty_dump::exprty_sidecar_path(&out_file_path).is_file();
    if out_file_path.is_file() && !need_exprty {
        if let Ok(existing) = ridx_format::IndexReader::open(&out_file_path) {
            if existing.header().version == ridx_format::CURRENT_FORMAT_VERSION && existing.unit_key() == unit_key && existing.generation() == snapshot {
                let target_triple = existing.target_triple().to_string();
                let enabled_features: Vec<String> = existing.enabled_features().map(str::to_string).collect();
                drop(existing);
                publish_workspace_sidecar(
                    tcx,
                    &crate_name,
                    &crate_version,
                    &suffix,
                    local_stable_crate_id,
                    caught_panics,
                    &unit_key,
                    &snapshot,
                    &out_file_path,
                    manifest_dir.as_deref(),
                    &deps_dir,
                    &dep_keys_or_names,
                    &extern_units,
                    &file_hashes,
                    compiler_args,
                    &enabled_features,
                    &target_triple,
                    cargo_lock_hash.as_deref(),
                );
                let file_size = fs::metadata(&out_file_path).map(|m| m.len()).unwrap_or(0);
                eprintln!(
                    "ridx: cache hit for workspace crate {} ({} KB, unit: {}) in {:.1} ms",
                    crate_name,
                    file_size / 1024,
                    &unit_key[..unit_key.len().min(8)],
                    start.elapsed().as_secs_f64() * 1000.0
                );
                return;
            }
        }
    }

    let mut visitor = HirVisitor {
        tcx,
        typeck: None,
        current_body_owner: None,
        package_root: None,
        writer: IndexWriter::new(&crate_name, &crate_version),
        krate_to_unit,
        seen_refs: std::collections::HashSet::new(),
        in_derived_impl: false,
    };
    visitor.writer.set_unit_key(&unit_key);
    let (target_triple, enabled_features) = crate::cfg_extract::populate_crate_cfgs(tcx, crate_cfg, compiler_args, &mut visitor.writer, true);

    let expr_ty_dump = extract_crate_items(tcx, &mut visitor, None);
    crate::notes::record_adt_layouts(tcx, &mut visitor);
    drop(visitor.seen_refs);

    visitor.writer.set_generation(&generation);
    visitor.writer.set_file_hashes(file_hashes.clone());

    let tmp_file_path = out_dir.join(format!("{crate_name}{suffix}.ridx.tmp.{}", std::process::id()));

    match File::create(&tmp_file_path) {
        Ok(f) => {
            let mut writer = BufWriter::new(f);
            let def_count = visitor.writer.definition_count();
            let ref_count = visitor.writer.reference_count();
            let type_count = visitor.writer.type_count();

            if let Err(e) = visitor.writer.write_to(&mut writer) {
                eprintln!("ridx-driver: write failed for {crate_name}: {e}");
                let _ = fs::remove_file(&tmp_file_path);
            } else {
                drop(writer);
                if let Err(e) = fs::rename(&tmp_file_path, &out_file_path) {
                    eprintln!("ridx-driver: failed to atomically rename {:?} to {:?}: {e}", tmp_file_path, out_file_path);
                    let _ = fs::remove_file(&tmp_file_path);
                } else {
                    if let Some(ref dump) = expr_ty_dump {
                        crate::expr_ty_dump::write_exprty_sidecar(&out_file_path, dump);
                    }
                    publish_workspace_sidecar(
                        tcx,
                        &crate_name,
                        &crate_version,
                        &suffix,
                        local_stable_crate_id,
                        caught_panics,
                        &unit_key,
                        &generation,
                        &out_file_path,
                        manifest_dir.as_deref(),
                        &deps_dir,
                        &dep_keys_or_names,
                        &extern_units,
                        &file_hashes,
                        compiler_args,
                        &enabled_features,
                        &target_triple,
                        cargo_lock_hash.as_deref(),
                    );

                    let file_size = fs::metadata(&out_file_path).map(|m| m.len()).unwrap_or(0);
                    if caught_panics > 0 {
                        eprintln!(
                            "ridx: indexed {} ({} defs, {} refs, {} types, {} KB in {:.1} ms, CAUGHT PANICS: {})",
                            crate_name,
                            def_count,
                            ref_count,
                            type_count,
                            file_size / 1024,
                            start.elapsed().as_secs_f64() * 1000.0,
                            caught_panics
                        );
                    } else {
                        eprintln!(
                            "ridx: indexed {} ({} defs, {} refs, {} types, {} KB in {:.1} ms)",
                            crate_name,
                            def_count,
                            ref_count,
                            type_count,
                            file_size / 1024,
                            start.elapsed().as_secs_f64() * 1000.0
                        );
                    }
                }
            }
        }
        Err(e) => {
            eprintln!("ridx-driver: failed to create temporary index {:?}: {e}", tmp_file_path);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn publish_workspace_sidecar(
    tcx: TyCtxt<'_>,
    crate_name: &str,
    crate_version: &str,
    suffix: &str,
    local_stable_crate_id: u64,
    caught_panics: usize,
    unit_key: &str,
    generation: &str,
    out_file_path: &Path,
    manifest_dir: Option<&Path>,
    deps_dir: &Path,
    dep_keys_or_names: &[String],
    extern_units: &std::collections::HashMap<String, String>,
    file_hashes: &std::collections::HashMap<String, u64>,
    compiler_args: &[String],
    enabled_features: &[String],
    target_triple: &str,
    cargo_lock_hash: Option<&str>,
) {
    let cas_key = sysroot::compute_sysroot_cas_key(tcx);
    // The index of an installed one is made alone (`sysroot::alone`): it names types as the crate sees them that is compiled,
    // and in one made here for all workspaces `ExitCode` was `test::ExitCode` when a test came first.
    if !sysroot::is_installed(tcx) {
        sysroot::ensure_sysroot_indexed(tcx, sysroot::discover_rust_src_path(tcx).as_deref());
    }

    let target_kind = determine_target_kind(compiler_args);
    let dep_info = serde_json::json!({
        "name": crate_name,
        "version": crate_version,
        "unit_key": unit_key,
        "generation": generation,
        "object_path": out_file_path.display().to_string(),
        "source_root": manifest_dir.map(|p| p.display().to_string()),
        "target_kind": target_kind.as_str(),
        "is_dependency": false,
        "dependencies": dep_keys_or_names,
        "extern_units": extern_units,
        "file_hashes": file_hashes,
        "own_sources": crate::metadata::own_source_files(tcx),
        "compiler_args": compiler_args,
        "env": super::unit_env::set_by_cargo(std::env::vars_os()),
        "enabled_features": enabled_features,
        "target": target_triple,
        "cargo_lock_hash": cargo_lock_hash,
        "stable_crate_id": format!("{:016x}", local_stable_crate_id),
        "caught_panics": caught_panics,
        "sysroot_cas_key": cas_key,
    });
    write_sidecar_metadata(deps_dir, crate_name, suffix, local_stable_crate_id, dep_info);
}
