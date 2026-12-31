/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A cache hit must describe this invocation, including the actual libraries passed by Mitts.

use super::super::read_record;
use crate::stand_in::{codegen_values, value_of, values_of};
use crate::unit_key::{dependency_unit_key, hash_file_contents, options_of, DependencyInputs};
use crate::IndexCallbacks;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::{env, fs};

#[derive(Default)]
pub(super) struct Inputs {
    pub names: Vec<String>,
    pub externs: BTreeMap<String, String>,
    keys: HashMap<PathBuf, String>,
    identity: Vec<String>,
}

fn binding(deps: &Path, name: &str, run: &str) -> Option<Value> {
    let record = read_record(&deps.join(format!("{name}.json")))?;
    (record["is_dependency"] == true && record["run"] == run && record["caught_panics"] == 0 && record["target_kind"] == "lib").then_some(record)
}

// A directory replaced at the same path is a different store.
#[cfg(unix)]
fn directory_id(path: &Path) -> Option<Value> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path).ok()?;
    Some(json!([meta.dev(), meta.ino()]))
}

#[cfg(not(unix))]
fn directory_id(_: &Path) -> Option<Value> {
    // Until the experiment knows how to identify a directory on this platform.
    None
}

impl Inputs {
    /// Resolve only the record named by the actual library. No bare-name fallback:
    /// multiple versions and feature sets can share that name.
    fn bind(&mut self, spec: &str, deps: &Path, run: &str) -> Option<String> {
        let (alias, file) = spec.split_once('=')?;
        let path = Path::new(file);
        // A procedural macro may read inputs that are absent from rustc's dep-info.
        if alias.is_empty() || alias.contains(':') || !path.is_absolute() || !path.is_file() || !matches!(path.extension()?.to_str()?, "rmeta" | "rlib") {
            return None;
        }
        let stem = path.file_stem()?.to_str()?;
        let stem = stem.strip_prefix("lib").unwrap_or(stem);
        let record = binding(deps, stem, run)?;
        let name = record["name"].as_str()?;
        let key = record["unit_key"].as_str()?;
        let suffix = stem.strip_prefix(name)?;
        if !suffix.starts_with('-') || key.is_empty() || record["stable_crate_id"].as_str()?.is_empty() {
            return None;
        }
        let recorded = record["compiler_args"].as_array()?;
        let suffix_flag = format!("extra-filename={suffix}");
        if !recorded.iter().any(|a| a == suffix_flag.as_str()) || !Path::new(record["object_path"].as_str()?).is_file() {
            return None;
        }
        let insert = |s: &str, map: &mut BTreeMap<String, String>| {
            let previous = map.insert(s.to_string(), key.to_string());
            previous.is_none_or(|old| old == key).then_some(())
        };
        insert(alias, &mut self.externs)?;
        insert(stem, &mut self.externs)?;
        for n in [alias, name, key] {
            if !self.names.iter().any(|s| s == n) {
                self.names.push(n.to_string());
            }
        }
        self.keys.insert(path.to_owned(), key.to_owned());
        Some(format!("{alias}={}:{key}:{:016x}", path.file_name()?.to_str()?, hash_file_contents(path)?))
    }

    pub fn of(callbacks: &IndexCallbacks) -> Option<Self> {
        let args = &callbacks.compiler_args;
        let deps = callbacks.env.out_dir.join(".deps");
        let run = env::var(ridx_format::KEEP_RUN_ENV).ok()?;
        let mut inputs = Self::default();
        for (i, arg) in args.iter().enumerate().skip(1) {
            let value = match args[i - 1].as_str() {
                "--extern" => inputs.bind(arg, &deps, &run)?,
                "--out-dir" => "<out>".to_string(),
                "-L" => {
                    let dir = Path::new(arg.strip_prefix("dependency=")?);
                    let libs = PathBuf::from(env::var_os(ridx_format::KEEP_DIR_ENV)?).join("libs");
                    if !dir.starts_with(libs) || !dir.is_dir() {
                        return None;
                    }
                    "<dependencies>".to_string()
                }
                "-C" if arg.starts_with("link-arg=-Wl,-oso_prefix,") => {
                    let root = Path::new(arg.strip_prefix("link-arg=-Wl,-oso_prefix,")?);
                    if root != Path::new(&env::var_os("RIDX_WORKSPACE_ROOT")?) {
                        return None;
                    }
                    "<oso-prefix>".to_string()
                }
                _ if arg.starts_with("--extern=") || arg.starts_with("--out-dir=") || (arg.starts_with("-L") && arg != "-L") => return None,
                _ => arg.clone(),
            };
            inputs.identity.push(value);
        }
        Some(inputs)
    }

    pub fn unit_key(&self, callbacks: &IndexCallbacks, name: &str, package: &Path) -> String {
        let compiler_args = &callbacks.compiler_args;
        let env = &callbacks.env;
        let inputs = DependencyInputs { compiler_args, driver_hash: env.driver_hash, key_of: &|library| self.keys.get(library).cloned(), decided: &BTreeMap::new() };
        dependency_unit_key(name, &env.pkg_version, Some(&options_of(compiler_args)), Some(package), &inputs)
    }
}

pub(super) struct Scope {
    pub store: PathBuf,
    pub package: PathBuf,
    pub sysroot: PathBuf,
    pub target: String,
    pub compiler: PathBuf,
}

impl Scope {
    // Detect replacement of target libraries under an unchanged compiler.
    #[cfg(unix)]
    fn libraries(&self) -> Option<u64> {
        use std::os::unix::fs::MetadataExt;
        let directory = self.sysroot.join("lib/rustlib").join(&self.target).join("lib");
        let mut libraries = BTreeMap::new();
        for file in fs::read_dir(directory).ok()? {
            let file = file.ok()?;
            let meta = fs::metadata(file.path()).ok()?;
            if meta.is_file() {
                libraries.insert(file.file_name().into_string().ok()?, (meta.dev(), meta.ino(), meta.len(), meta.ctime(), meta.ctime_nsec()));
            }
        }
        if libraries.is_empty() {
            return None;
        }
        Some(ridx_format::fnv1a_64(&serde_json::to_vec(&libraries).ok()?))
    }

    #[cfg(not(unix))]
    fn libraries(&self) -> Option<u64> {
        None
    }

    pub fn current(callbacks: &IndexCallbacks) -> Option<Self> {
        let env = &callbacks.env;
        let args = &callbacks.compiler_args;
        env.keep.as_ref()?;
        if env.record_only || env.buffers.is_some() || env.build_out_dir.is_some() || env::var_os("CARGO_PRIMARY_PACKAGE").is_some() {
            return None;
        }
        if value_of(args, "--crate-type")? != "rlib"
            || values_of(args, "--crate-type").count() != 1
            || value_of(args, "--emit")? != "dep-info,metadata"
            || values_of(args, "--emit").count() != 1
            || values_of(args, "--out-dir").count() != 1
            || codegen_values(args).any(|v| v.starts_with("incremental="))
            || args.iter().any(|s| s == "-o" || s.starts_with("--sysroot") || s.starts_with("--remap-path-prefix") || s.starts_with('@'))
        {
            return None;
        }
        let store = PathBuf::from(env::var_os("MITTS_CACHE_DIR")?).canonicalize().ok()?;
        let package = env.manifest_dir.as_ref()?.canonicalize().ok()?;
        if !package.starts_with(store.join("sources")) && !package.starts_with(store.join("git/checkouts")) {
            return None;
        }
        if env::current_dir().ok()?.canonicalize().ok()? != package {
            return None;
        }
        let manifest = fs::read_to_string(package.join("Cargo.toml")).ok()?;
        if package.join("build.rs").exists() || manifest.lines().filter_map(|line| line.split_once('=')).any(|(k, v)| k.trim() == "build" && v.trim() != "false") {
            return None;
        }
        let sysroot = PathBuf::from(env::var_os("RIDX_MITTS_SYSROOT")?).canonicalize().ok()?;
        let compiler = PathBuf::from(env::args_os().nth(1)?).canonicalize().ok()?;
        if compiler != sysroot.join("bin").join(format!("rustc{}", env::consts::EXE_SUFFIX)).canonicalize().ok()? {
            return None;
        }
        let target = value_of(args, "--target").map(str::to_owned).unwrap_or_else(|| rustc_session::config::host_tuple().to_string());
        sysroot.join("lib/rustlib").join(&target).join("lib").is_dir().then_some(Self { store, package, sysroot, target, compiler })
    }

    pub fn identity(&self, callbacks: &IndexCallbacks, inputs: &Inputs, key: &str) -> Option<Value> {
        Some(json!({
            "schema": 2, "format": ridx_format::CURRENT_FORMAT_VERSION, "revision": ridx_format::EXTRACTOR_REVISION, "libraries":self.libraries()?,
            "store":self.store, "store_id":directory_id(&self.store)?,
            "sysroot":self.sysroot, "sysroot_id":directory_id(&self.sysroot)?, "target":self.target, "compiler":hash_file_contents(&self.compiler)?,
            "driver": hash_file_contents(&env::current_exe().ok()?)?, "driver_key":callbacks.env.driver_hash,
            "unit":key, "package":self.package, "manifest":hash_file_contents(&self.package.join("Cargo.toml"))?,
            "flags":inputs.identity
        }))
    }
}
