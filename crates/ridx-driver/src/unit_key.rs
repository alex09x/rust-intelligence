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

pub(crate) fn extract_target_disambiguator(args: &[String]) -> Option<String> {
    for i in 0..args.len() {
        let arg = &args[i];
        if let Some(rest) = arg.strip_prefix("-Cextra-filename=") {
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
        if arg == "-C" && i + 1 < args.len() {
            if let Some(rest) = args[i + 1].strip_prefix("extra-filename=") {
                if !rest.is_empty() {
                    return Some(rest.to_string());
                }
            }
        }
    }
    for i in 0..args.len() {
        let arg = &args[i];
        if let Some(rest) = arg.strip_prefix("--crate-type=") {
            if !rest.is_empty() {
                return Some(format!("_{rest}"));
            }
        }
        if arg == "--crate-type" && i + 1 < args.len() {
            return Some(format!("_{}", args[i + 1]));
        }
    }
    None
}

pub(crate) fn hash_directory_contents(dir: &Path) -> Option<u64> {
    if !dir.is_dir() {
        return None;
    }
    let mut entries = Vec::new();
    fn visit(d: &Path, base: &Path, list: &mut Vec<(String, u64)>) {
        if let Ok(rd) = fs::read_dir(d) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() {
                    let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().to_string();
                    let hash = fs::read(&p).map(|b| ridx_format::fnv1a_64(&b)).unwrap_or(0);
                    list.push((rel, hash));
                } else if p.is_dir() {
                    visit(&p, base, list);
                }
            }
        }
    }
    visit(dir, dir, &mut entries);
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher_input = Vec::new();
    for (rel, h) in entries {
        hasher_input.extend_from_slice(rel.as_bytes());
        hasher_input.extend_from_slice(&h.to_le_bytes());
    }
    Some(ridx_format::fnv1a_64(&hasher_input))
}

pub(crate) fn hash_file_contents(path: &Path) -> Option<u64> {
    let bytes = fs::read(path).ok()?;
    Some(ridx_format::fnv1a_64(&bytes))
}

#[cfg(test)]
pub(crate) fn compute_dependency_unit_key(crate_name: &str, crate_version: &str, disambiguator: Option<&str>, manifest_dir: Option<&Path>, compiler_args: &[String]) -> String {
    compute_dependency_unit_key_with_out_dir(crate_name, crate_version, disambiguator, manifest_dir, compiler_args, std::env::var("OUT_DIR").ok().as_deref().map(Path::new))
}

#[cfg(test)]
pub(crate) fn compute_dependency_unit_key_with_out_dir(
    crate_name: &str,
    crate_version: &str,
    disambiguator: Option<&str>,
    manifest_dir: Option<&Path>,
    compiler_args: &[String],
    out_dir: Option<&Path>,
) -> String {
    compute_dependency_unit_key_with_env(crate_name, crate_version, disambiguator, manifest_dir, compiler_args, out_dir, ridx_format::get_driver_hash())
}

/// The key of a crate that is not of the workspace. The cache that all workspaces share has its index by this key, so all it
/// was compiled from is in it.
pub(crate) fn compute_dependency_unit_key_with_env(
    crate_name: &str,
    crate_version: &str,
    disambiguator: Option<&str>,
    manifest_dir: Option<&Path>,
    compiler_args: &[String],
    out_dir: Option<&Path>,
    driver_hash: u64,
) -> String {
    let unit = unit_of(crate_name, crate_version, disambiguator, manifest_dir, compiler_args);
    digest(&format!("{unit}:{}", inputs_of(compiler_args, out_dir, driver_hash)))
}

/// The key of a crate of the workspace, by which those that use it name it. It says which unit it is, and nothing of what the
/// unit was compiled from (see [`workspace_inputs`]): with the files of its libraries in the key, an edit of a body in `base`
/// and one in `mid` gave `mid` another key, and each crate that uses `mid` and was not compiled again named a unit that was in
/// no index.
pub(crate) fn workspace_unit_key(crate_name: &str, crate_version: &str, disambiguator: Option<&str>, manifest_dir: Option<&Path>, compiler_args: &[String]) -> String {
    digest(&unit_of(crate_name, crate_version, disambiguator, manifest_dir, compiler_args))
}

/// What a crate of the workspace was compiled from besides its own text. Its index is made again when that changed.
pub(crate) fn workspace_inputs(manifest_dir: Option<&Path>, compiler_args: &[String], out_dir: Option<&Path>, driver_hash: u64) -> String {
    let lock_hash = manifest_dir.and_then(|dir| crate::cfg_extract::resolve_workspace_cargo_lock_hash(Some(dir))).unwrap_or_default();
    digest(&format!("{}:lock={lock_hash}", inputs_of(compiler_args, out_dir, driver_hash)))
}

fn digest(text: &str) -> String {
    format!("{:016x}", ridx_format::fnv1a_64(text.as_bytes()))
}

/// What tells a unit from others: the crate, the name its files have, the package, the target and the `--cfg`s.
fn unit_of(crate_name: &str, crate_version: &str, disambiguator: Option<&str>, manifest_dir: Option<&Path>, compiler_args: &[String]) -> String {
    let mut key_str = format!("{crate_name}:{crate_version}:{}:v{}", disambiguator.unwrap_or(""), ridx_format::CURRENT_FORMAT_VERSION);
    if let Some(m) = manifest_dir {
        key_str.push(':');
        key_str.push_str(&m.display().to_string());
    }
    // Effective target: from args, env, or host tuple
    let mut target = std::env::var("TARGET").ok();
    for i in 0..compiler_args.len() {
        if compiler_args[i] == "--target" && i + 1 < compiler_args.len() {
            target = Some(compiler_args[i + 1].clone());
            break;
        } else if let Some(rest) = compiler_args[i].strip_prefix("--target=") {
            target = Some(rest.to_string());
            break;
        }
    }
    let effective_target = target.unwrap_or_else(|| rustc_session::config::host_tuple().to_string());
    key_str.push(':');
    key_str.push_str(&effective_target);

    // Extract and sort all `--cfg` flags
    let mut cfgs = Vec::new();
    for i in 0..compiler_args.len() {
        if compiler_args[i] == "--cfg" && i + 1 < compiler_args.len() {
            cfgs.push(compiler_args[i + 1].clone());
        } else if let Some(rest) = compiler_args[i].strip_prefix("--cfg=") {
            cfgs.push(rest.to_string());
        }
    }
    cfgs.sort();
    for cfg in cfgs {
        key_str.push_str(":cfg=");
        key_str.push_str(&cfg);
    }
    key_str
}

/// What a unit is compiled from besides its own text: the driver, the contents of the libraries, and those of `OUT_DIR`.
fn inputs_of(compiler_args: &[String], out_dir: Option<&Path>, driver_hash: u64) -> String {
    let mut key_str = format!("ext{}:drv={driver_hash:016x}", ridx_format::EXTRACTOR_VERSION);

    // Extract and sort all `--extern` flags, hashing dependency artifact content instead of physical target paths
    let mut externs = Vec::new();
    for i in 0..compiler_args.len() {
        if compiler_args[i] == "--extern" && i + 1 < compiler_args.len() {
            externs.push(compiler_args[i + 1].clone());
        } else if let Some(rest) = compiler_args[i].strip_prefix("--extern=") {
            externs.push(rest.to_string());
        }
    }
    externs.sort();
    for ext in externs {
        if let Some((name_part, path_str)) = ext.split_once('=') {
            let p = Path::new(path_str);
            if p.is_file() {
                let digest = hash_file_contents(p).unwrap_or(0);
                key_str.push_str(&format!(":ext={name_part}:digest={:016x}", digest));
            } else {
                key_str.push_str(&format!(":ext={name_part}:missing"));
            }
        } else {
            key_str.push_str(&format!(":ext={ext}"));
        }
    }

    // Hash OUT_DIR contents if present
    if let Some(out_dir_path) = out_dir {
        if let Some(out_hash) = hash_directory_contents(out_dir_path) {
            key_str.push_str(&format!(":outdir={:016x}", out_hash));
        }
    }
    key_str
}
