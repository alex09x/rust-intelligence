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
use crate::stand_in::{codegen_values, value_of, values_of};
use std::collections::BTreeMap;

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

/// What tells the units of one dependency apart where the names of their files cannot: Mitts names a crate after the contents of the libraries that it is
/// compiled against, and those have paths of the build in them.
pub(crate) fn options_of(args: &[String]) -> String {
    const TOLD: [&str; 6] = ["opt-level=", "debug-assertions=", "overflow-checks=", "panic=", "target-cpu=", "target-feature="];
    let mut options: Vec<&str> = codegen_values(args).filter(|option| TOLD.iter().any(|name| option.starts_with(name))).collect();
    // In their order: of `-Ctarget-feature=+sse3 -Ctarget-feature=-sse3` the last one counts.
    options.extend(values_of(args, "--crate-type").chain(value_of(args, "--edition")));
    options.join(",")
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

/// What a crate that is not of the workspace was compiled from besides its own text. Nothing in it tells the directory that the build is in: two worktrees
/// of a repository have the same.
pub(crate) struct DependencyInputs<'a> {
    pub compiler_args: &'a [String],
    pub driver_hash: u64,
    /// The key of the crate whose library is at a path, when that is one of them too. The library itself has paths of the build in it: that of a
    /// file which its build script wrote, or its own when it has macros.
    pub key_of: &'a dyn Fn(&Path) -> Option<String>,
    /// See [`decided_by_script`](crate::generated::decided_by_script).
    pub decided: &'a BTreeMap<String, u64>,
}

/// The key of a crate that is not of the workspace. The cache that all workspaces share has its index by this key, so all it
/// was compiled from is in it.
pub(crate) fn dependency_unit_key(crate_name: &str, crate_version: &str, disambiguator: Option<&str>, manifest_dir: Option<&Path>, inputs: &DependencyInputs<'_>) -> String {
    let unit = unit_of(crate_name, crate_version, disambiguator, manifest_dir, inputs.compiler_args);
    let decided: String = inputs.decided.iter().map(|(name, hash)| format!(":script={name}:{hash:016x}")).collect();
    digest(&format!("{unit}:{}{decided}", inputs_of(inputs.compiler_args, inputs.key_of, inputs.driver_hash)))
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
    let generated = out_dir.and_then(hash_directory_contents).map(|hash| format!(":outdir={hash:016x}")).unwrap_or_default();
    digest(&format!("{}{generated}:lock={lock_hash}", inputs_of(compiler_args, &|_| None, driver_hash)))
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

/// What a unit is compiled from besides its own text and what its build script wrote: the driver, and the libraries, each by its key when `key_of` has one
/// and by its contents when not.
fn inputs_of(compiler_args: &[String], key_of: &dyn Fn(&Path) -> Option<String>, driver_hash: u64) -> String {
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
            if let Some(key) = key_of(p) {
                key_str.push_str(&format!(":ext={name_part}:unit={key}"));
            } else if p.is_file() {
                let digest = hash_file_contents(p).unwrap_or(0);
                key_str.push_str(&format!(":ext={name_part}:digest={:016x}", digest));
            } else {
                key_str.push_str(&format!(":ext={name_part}:missing"));
            }
        } else {
            key_str.push_str(&format!(":ext={ext}"));
        }
    }
    key_str
}
