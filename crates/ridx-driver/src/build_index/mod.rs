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
pub(crate) mod restore;
mod unit_env;
mod workspace;

use crate::generated;
use dependency::build_immutable_dependency_index;
use std::collections::BTreeMap;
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
    /// What the build script of a dependency wrote and the compiler read.
    generated: Option<Generated<'a>>,
    out_dir: &'a Path,
    cache_dir: &'a Path,
    driver_hash: u64,
    compiler_args: &'a [String],
}

/// The files of the directory that a build script wrote to, with a hash of each.
struct Generated<'a> {
    dir: &'a Path,
    files: BTreeMap<String, u64>,
}

fn read_record(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// What the record of a unit says of it.
struct RecordedUnit {
    key: String,
    /// The name of the crate.
    name: Option<String>,
    /// Whether it is not of the workspace, so that the key says what it was compiled from.
    is_dependency: bool,
    /// Where its build script wrote the files that its code includes ([`generated`]).
    out_dir: Option<String>,
}

fn recorded_unit(path: &Path) -> Option<RecordedUnit> {
    let record = read_record(path)?;
    let text = |field: &str| record[field].as_str().map(str::to_string);
    Some(RecordedUnit { key: text("unit_key")?, name: text("name"), is_dependency: record["is_dependency"] == true, out_dir: text("out_dir") })
}

/// The unit whose library is the file at `library`, by the records in `dirs`.
fn unit_of_file(dirs: &[&Path], library: &Path) -> Option<RecordedUnit> {
    let stem = library.file_stem()?.to_str()?;
    let names = [stem.strip_prefix("lib").unwrap_or(stem), stem];
    dirs.iter().flat_map(|dir| names.map(|name| dir.join(format!("{name}.json")))).find_map(|path| recorded_unit(&path))
}

/// The units that a crate is compiled against.
struct Units {
    /// The names and the keys of those that it names.
    keys_or_names: Vec<String>,
    /// The key of each by the names that it has here.
    externs: std::collections::HashMap<String, String>,
    of_crates: std::collections::HashMap<rustc_span::def_id::CrateNum, String>,
    /// The directories in which the build scripts of dependencies wrote files, each with that of the copies.
    generated: Vec<(String, PathBuf)>,
}

fn resolve_extern_and_crate_units(tcx: TyCtxt<'_>, compiler_args: &[String], (deps_dir, extra_dir): (&Path, &Path), unit_key: &str, cache_dir: &Path) -> Units {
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
            if let Some(RecordedUnit { key: uk, name, .. }) = resolved {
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

    let (mut krate_to_unit, mut generated) = (std::collections::HashMap::new(), Vec::new());
    krate_to_unit.insert(rustc_span::def_id::LOCAL_CRATE, unit_key.to_string());

    for &cnum in tcx.crates(()) {
        let stable_id = tcx.stable_crate_id(cnum).as_u64();
        let cname = tcx.crate_name(cnum).to_string();
        let csource = tcx.used_crate_source(cnum);
        let cand_path = csource.rmeta.as_deref().or_else(|| csource.rlib.as_deref()).or_else(|| csource.dylib.as_deref());

        // The stable crate id first (it tells versions of one crate apart, e.g. syn 2 and 3), then the file, then the
        // name.
        let of_id = recorded_unit(&deps_dir.join(format!("{cname}_{stable_id:016x}.json")));
        let found = of_id.or_else(|| of_file(cand_path?));
        if let Some((out_dir, unit)) = found.as_ref().filter(|unit| unit.is_dependency).and_then(|unit| Some((unit.out_dir.clone()?, unit))) {
            generated.push((out_dir, ridx_format::cache_generated_dir(cache_dir, &unit.key)));
        }
        if let Some(uk) = found.map(|unit| unit.key).or_else(|| extern_units.get(&cname).cloned()) {
            krate_to_unit.insert(cnum, uk);
        }
    }

    Units { keys_or_names: dep_keys_or_names, externs: extern_units, of_crates: krate_to_unit, generated }
}

pub(crate) fn build_crate_index(tcx: TyCtxt<'_>, env: &DriverEnv, disambiguator: Option<&str>, compiler_args: &[String]) {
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

    let deps_dir = out_dir.join(".deps");
    let _ = fs::create_dir_all(&deps_dir);
    let extra_dir = out_dir.join(ridx_format::EXTRA_DIR).join(".deps");

    let (package, build_out_dir) = (manifest_dir.as_deref(), env.build_out_dir.as_deref());
    let made = build_out_dir.filter(|_| is_immutable).map(|dir| generated::read_from(tcx, dir)).unwrap_or_default();
    let (unit_key, inputs) = if is_immutable {
        let key_of = |library: &Path| unit_of_file(&[&deps_dir, &extra_dir], library).filter(|unit| unit.is_dependency).map(|unit| unit.key);
        let decided = generated::decided_by_script(tcx, build_out_dir, &made);
        let inputs = DependencyInputs { compiler_args, driver_hash: env.driver_hash, key_of: &key_of, decided: &decided };
        let options = env.keep.is_some().then(|| options_of(compiler_args));
        (dependency_unit_key(&crate_name, &crate_version, options.as_deref().or(disambiguator), package, &inputs), String::new())
    } else {
        let unit_key = workspace_unit_key(&crate_name, &crate_version, disambiguator, package, compiler_args);
        (unit_key, workspace_inputs(package, compiler_args, build_out_dir, env.driver_hash))
    };

    let mut units = resolve_extern_and_crate_units(tcx, compiler_args, (&deps_dir, &extra_dir), &unit_key, &env.cache_dir);
    let generated = build_out_dir.filter(|_| !made.is_empty()).map(|dir| Generated { dir, files: made });
    if let Some(generated) = &generated {
        units.generated.push((generated.dir.display().to_string(), ridx_format::cache_generated_dir(&env.cache_dir, &unit_key)));
    }
    generated::name_copies(units.generated);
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
        dep_keys_or_names: units.keys_or_names,
        extern_units: units.externs,
        krate_to_unit: units.of_crates,
        generated,
        out_dir,
        cache_dir: &env.cache_dir,
        driver_hash: env.driver_hash,
        compiler_args,
    };
    if is_immutable {
        build_immutable_dependency_index(tcx, ctx);
    } else if env.record_only {
        record_workspace_crate(tcx, ctx);
    } else {
        build_workspace_crate_index(tcx, ctx);
    }
}
