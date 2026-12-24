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

mod dependency;
mod unit_env;
mod workspace;

use dependency::build_immutable_dependency_index;
use workspace::{build_workspace_crate_index, record_workspace_crate};

struct CrateIndexBuildContext<'a> {
    start: Instant,
    local_stable_crate_id: u64,
    caught_panics: usize,
    crate_name: String,
    crate_version: String,
    manifest_dir: Option<PathBuf>,
    suffix: String,
    unit_key: String,
    /// What a crate of the workspace is compiled from besides its text.
    inputs: String,
    deps_dir: PathBuf,
    /// Where the records of the libraries are that the index does not hold.
    extra_dir: PathBuf,
    dep_keys_or_names: Vec<String>,
    extern_units: std::collections::HashMap<String, String>,
    krate_to_unit: std::collections::HashMap<rustc_span::def_id::CrateNum, String>,
    out_dir: &'a Path,
    cache_dir: &'a Path,
    driver_hash: u64,
    compiler_args: &'a [String],
    crate_cfg: &'a [String],
}

fn read_record(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// The unit that the record at `path` is of: its key, and the name of its crate.
fn recorded_unit(path: &Path) -> Option<(String, Option<String>)> {
    let record = read_record(path)?;
    Some((record["unit_key"].as_str()?.to_string(), record["name"].as_str().map(str::to_string)))
}

/// The unit whose library is the file at `library`, by the records in `dirs`.
fn unit_of_file(dirs: &[&Path], library: &Path) -> Option<(String, Option<String>)> {
    let stem = library.file_stem()?.to_str()?;
    let names = [stem.strip_prefix("lib").unwrap_or(stem), stem];
    dirs.iter().flat_map(|dir| names.map(|name| dir.join(format!("{name}.json")))).find_map(|path| recorded_unit(&path))
}

fn resolve_extern_and_crate_units(
    tcx: TyCtxt<'_>,
    compiler_args: &[String],
    deps_dir: &Path,
    extra_dir: &Path,
    unit_key: &str,
) -> (Vec<String>, std::collections::HashMap<String, String>, std::collections::HashMap<rustc_span::def_id::CrateNum, String>) {
    let mut dep_keys_or_names = Vec::new();
    let mut extern_units = std::collections::HashMap::new();
    // The file tells the library, one that the index does not hold too: by its name it was another of the crate, with other
    // features.
    let of_file = |library: &Path| unit_of_file(&[deps_dir, extra_dir], library);

    for i in 0..compiler_args.len() {
        let arg = &compiler_args[i];
        let ext_val = if arg == "--extern" && i + 1 < compiler_args.len() { Some(compiler_args[i + 1].as_str()) } else { arg.strip_prefix("--extern=") };
        if let Some(val) = ext_val {
            let (name_part, path_opt) = if let Some((n, p)) = val.split_once('=') {
                (n.trim(), Some(p.trim()))
            } else if let Some((n, p)) = val.split_once(':') {
                (n.trim(), Some(p.trim()))
            } else {
                (val.trim(), None)
            };

            let clean_alias = name_part.rsplit(':').next().unwrap_or(name_part);
            if !clean_alias.is_empty() && !dep_keys_or_names.contains(&clean_alias.to_string()) {
                dep_keys_or_names.push(clean_alias.to_string());
            }

            let resolved = path_opt.and_then(|p| of_file(Path::new(p))).or_else(|| recorded_unit(&deps_dir.join(format!("{clean_alias}.json"))));
            if let Some((uk, name)) = resolved {
                if let Some(dep_name) = name.filter(|name| path_opt.is_some() && !dep_keys_or_names.contains(name)) {
                    dep_keys_or_names.push(dep_name);
                }
                extern_units.insert(clean_alias.to_string(), uk.clone());
                if let Some(p_str) = path_opt {
                    let p = Path::new(p_str);
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        let stem_without_lib = stem.strip_prefix("lib").unwrap_or(stem);
                        extern_units.insert(stem_without_lib.to_string(), uk.clone());
                    }
                }
                if !dep_keys_or_names.contains(&uk) {
                    dep_keys_or_names.push(uk);
                }
            }
        }
    }

    let mut krate_to_unit: std::collections::HashMap<rustc_span::def_id::CrateNum, String> = std::collections::HashMap::new();
    krate_to_unit.insert(rustc_span::def_id::LOCAL_CRATE, unit_key.to_string());

    for &cnum in tcx.crates(()) {
        let stable_id = tcx.stable_crate_id(cnum).as_u64();
        let cname = tcx.crate_name(cnum).to_string();
        let csource = tcx.used_crate_source(cnum);
        let cand_path = csource.rmeta.as_deref().or_else(|| csource.rlib.as_deref()).or_else(|| csource.dylib.as_deref());

        // The stable crate id first (it tells versions of one crate apart, e.g. syn 2 and 3), then the file, then the
        // name.
        let of_id = recorded_unit(&deps_dir.join(format!("{cname}_{stable_id:016x}.json")));
        let found = of_id.or_else(|| of_file(cand_path?)).map(|(unit, _)| unit).or_else(|| extern_units.get(&cname).cloned());
        if let Some(uk) = found {
            krate_to_unit.insert(cnum, uk);
        }
    }

    (dep_keys_or_names, extern_units, krate_to_unit)
}

pub(crate) fn build_crate_index(tcx: TyCtxt<'_>, env: &DriverEnv, disambiguator: Option<&str>, compiler_args: &[String], crate_cfg: &[String]) {
    let out_dir = &env.out_dir;
    let start = Instant::now();
    let local_stable_crate_id = tcx.stable_crate_id(rustc_span::def_id::LOCAL_CRATE).as_u64();
    let caught_panics = CAUGHT_PANICS.load(std::sync::atomic::Ordering::Relaxed);
    let crate_name = tcx.crate_name(rustc_span::def_id::LOCAL_CRATE).to_string();
    let crate_version = env.pkg_version.clone();

    let manifest_dir = env.manifest_dir.clone();
    let is_immutable = manifest_dir.as_ref().map(|m| is_immutable_package(m)).unwrap_or(false);

    let suffix = match disambiguator {
        Some(d) if d.starts_with('-') || d.starts_with('_') => d.to_string(),
        Some(d) if !d.is_empty() => format!("_{d}"),
        _ => String::new(),
    };

    let (package, build_out_dir) = (manifest_dir.as_deref(), env.build_out_dir.as_deref());
    let (unit_key, inputs) = if is_immutable {
        (compute_dependency_unit_key_with_env(&crate_name, &crate_version, disambiguator, package, compiler_args, build_out_dir, env.driver_hash), String::new())
    } else {
        let unit_key = workspace_unit_key(&crate_name, &crate_version, disambiguator, package, compiler_args);
        (unit_key, workspace_inputs(package, compiler_args, build_out_dir, env.driver_hash))
    };

    let deps_dir = out_dir.join(".deps");
    let _ = fs::create_dir_all(&deps_dir);
    let extra_dir = out_dir.join(ridx_format::EXTRA_DIR).join(".deps");

    let (dep_keys_or_names, extern_units, krate_to_unit) = resolve_extern_and_crate_units(tcx, compiler_args, &deps_dir, &extra_dir, &unit_key);
    let ctx = CrateIndexBuildContext {
        start,
        local_stable_crate_id,
        caught_panics,
        crate_name,
        crate_version,
        manifest_dir,
        suffix,
        unit_key,
        inputs,
        deps_dir,
        extra_dir,
        dep_keys_or_names,
        extern_units,
        krate_to_unit,
        out_dir,
        cache_dir: &env.cache_dir,
        driver_hash: env.driver_hash,
        compiler_args,
        crate_cfg,
    };
    if is_immutable {
        build_immutable_dependency_index(tcx, ctx);
    } else if env.record_only {
        record_workspace_crate(tcx, ctx);
    } else {
        build_workspace_crate_index(tcx, ctx);
    }
}
