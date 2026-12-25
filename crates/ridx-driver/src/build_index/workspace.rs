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
use std::collections::HashMap;

impl CrateIndexBuildContext<'_> {
    /// The record of the crate as it was compiled from the sources in `file_hashes`, for `target` with `features`. It does
    /// not say where the index is.
    fn record(&self, tcx: TyCtxt<'_>, file_hashes: &HashMap<String, u64>, generation: &str, target: &str, features: &[String]) -> serde_json::Value {
        let manifest_dir = self.manifest_dir.as_deref();
        serde_json::json!({
            "name": self.crate_name,
            "version": self.crate_version,
            "unit_key": self.unit_key,
            "inputs": self.inputs,
            "generation": generation,
            "source_root": manifest_dir.map(|p| p.display().to_string()),
            "target_kind": determine_target_kind(self.compiler_args).as_str(),
            "is_dependency": false,
            "dependencies": self.dep_keys_or_names,
            "extern_units": self.extern_units,
            "file_hashes": file_hashes,
            "own_sources": own_source_files(tcx),
            "compiler_args": self.compiler_args,
            "env": unit_env::set_by_cargo(std::env::vars_os()),
            "enabled_features": features,
            "target": target,
            "cargo_lock_hash": cfg_extract::resolve_workspace_cargo_lock_hash(manifest_dir),
            "stable_crate_id": format!("{:016x}", self.local_stable_crate_id),
            "caught_panics": self.caught_panics,
            "sysroot_cas_key": sysroot::compute_sysroot_cas_key(tcx),
        })
    }

    /// Publishes `record`, of the crate whose index is at `index`.
    fn publish(&self, tcx: TyCtxt<'_>, mut record: serde_json::Value, index: &Path) {
        // The index of an installed one is made alone (`sysroot::alone`): it names types as the crate sees them that is
        // compiled, and in one made here for all workspaces `ExitCode` was `test::ExitCode` when a test came first.
        if !sysroot::is_installed(tcx) {
            sysroot::ensure_sysroot_indexed(tcx, sysroot::discover_rust_src_path(tcx).as_deref());
        }
        record["object_path"] = index.display().to_string().into();
        write_sidecar_metadata(&self.deps_dir, &self.crate_name, &self.suffix, self.local_stable_crate_id, record);
    }
}

/// Which text the index of a crate is of, compiled from the sources with the digest `snapshot`. The index of a compile
/// that ended in errors is not taken again for the same text: what stopped the compiler may not be in the text (a library
/// whose file was gone, a variable that was not set). One written without errors stays when the same text has some.
fn generation_of(tcx: TyCtxt<'_>, snapshot: &str) -> String {
    let errors = if tcx.dcx().has_errors_excluding_lint_errors().is_some() { "-errors" } else { "" };
    format!("{snapshot}{errors}")
}

fn snapshot_of(file_hashes: &HashMap<String, u64>) -> String {
    format!("{:016x}", ridx_format::compute_source_snapshot_digest(file_hashes))
}

/// Records a library that is not in the index (`ridx_format::RECORD_ONLY_ENV`).
pub(super) fn record_workspace_crate(tcx: TyCtxt<'_>, ctx: CrateIndexBuildContext<'_>) {
    let file_hashes = collect_file_hashes(tcx, None, ctx.manifest_dir.as_deref());
    let mut writer = IndexWriter::new(&ctx.crate_name, &ctx.crate_version);
    let (target, features) = cfg_extract::populate_crate_cfgs(tcx, &mut writer, true);
    let record = ctx.record(tcx, &file_hashes, &generation_of(tcx, &snapshot_of(&file_hashes)), &target, &features);
    write_extra_record(&ctx.extra_dir, &ctx.crate_name, &ctx.suffix, record);
    eprintln!("ridx: recorded {} (in {:.1} ms), which the index does not hold", ctx.crate_name, ctx.start.elapsed().as_secs_f64() * 1000.0);
}

pub(super) fn build_workspace_crate_index(tcx: TyCtxt<'_>, mut ctx: CrateIndexBuildContext<'_>) {
    let (out_dir, start, caught_panics) = (ctx.out_dir, ctx.start, ctx.caught_panics);
    // Workspace crate: write to out_dir
    if let Err(e) = fs::create_dir_all(out_dir) {
        eprintln!("ridx-driver: failed to create out_dir {:?}: {e}", out_dir);
        return;
    }

    let krate_to_unit = std::mem::take(&mut ctx.krate_to_unit);
    let (crate_name, suffix, unit_key) = (&ctx.crate_name, &ctx.suffix, &ctx.unit_key);
    let out_file_path = out_dir.join(format!("{crate_name}{suffix}.ridx"));
    let file_hashes = collect_file_hashes(tcx, None, ctx.manifest_dir.as_deref());
    let snapshot = snapshot_of(&file_hashes);
    let generation = generation_of(tcx, &snapshot);

    let need_exprty = crate::expr_ty_dump::dump_enabled() && !crate::expr_ty_dump::exprty_sidecar_path(&out_file_path).is_file();
    // Its record tells whether the index there was compiled against the same libraries, which the key does not. A run of the
    // builder has set it aside.
    let record_in = |dir: &Path| read_record(&dir.join(".deps").join(format!("{crate_name}{suffix}.json")));
    let has_these_inputs = || record_in(out_dir).or_else(|| record_in(&out_dir.join(ridx_format::STALE_DIR))).is_some_and(|record| record["inputs"] == *ctx.inputs);
    if out_file_path.is_file() && !need_exprty {
        if let Ok(existing) = ridx_format::IndexReader::open(&out_file_path) {
            let is_of_this_text = existing.header().version == ridx_format::CURRENT_FORMAT_VERSION && existing.unit_key() == unit_key && existing.generation() == snapshot;
            if is_of_this_text && has_these_inputs() {
                let target_triple = existing.target_triple().to_string();
                let enabled_features: Vec<String> = existing.enabled_features().map(str::to_string).collect();
                drop(existing);
                ctx.publish(tcx, ctx.record(tcx, &file_hashes, &snapshot, &target_triple, &enabled_features), &out_file_path);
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
        writer: IndexWriter::new(crate_name, &ctx.crate_version),
        krate_to_unit,
        seen_refs: std::collections::HashSet::new(),
        typed_names: std::collections::HashSet::new(),
        in_macros: Default::default(),
        around: rustc_span::DUMMY_SP,
        in_derived_impl: false,
    };
    visitor.writer.set_unit_key(unit_key);
    let (target_triple, enabled_features) = cfg_extract::populate_crate_cfgs(tcx, &mut visitor.writer, true);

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
                    ctx.publish(tcx, ctx.record(tcx, &file_hashes, &generation, &target_triple, &enabled_features), &out_file_path);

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
