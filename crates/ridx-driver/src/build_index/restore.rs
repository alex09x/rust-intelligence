/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Opt-in same-store experiment. Only the driver can see this invocation's
//! arguments and decide to fall back before the next unit starts.

use super::{read_record, IndexCallbacks};
use crate::stand_in::value_of;
use crate::unit_key::hash_file_contents;
use inputs::{Inputs, Scope};
use ridx_format::{fnv1a_64, normalized_source_hash, IndexReader};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::{env, fs};

mod inputs;
mod publish;

pub(crate) struct Trial {
    scope: Scope,
    inputs: Inputs,
    name: String,
    suffix: String,
    unit: String,
    identity: Value,
    key: String,
    package: PathBuf,
    object: PathBuf,
    deps: PathBuf,
    out: PathBuf,
}

const OUTPUT: &str = "@RIDX_METADATA_OUTPUT@";

impl Trial {
    pub(crate) fn for_unit(callbacks: &IndexCallbacks) -> Option<Self> {
        if env::var("RIDX_MITTS_RESTORE").as_deref() != Ok("1") {
            return None;
        }
        let args = &callbacks.compiler_args;
        let name = value_of(args, "--crate-name")?.to_string();
        let suffix = callbacks.disambiguator.clone()?;
        let safe = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !safe(&name) || !safe(suffix.strip_prefix('-')?) {
            return None;
        }
        let scope = Scope::current(callbacks)?;
        let out = PathBuf::from(value_of(args, "--out-dir")?);
        let relative = out.canonicalize().ok()?;
        if !relative.strip_prefix(&scope.store).ok()?.components().next()?.as_os_str().to_str()?.starts_with("cas-ephemeral-") {
            return None;
        }
        let inputs = Inputs::of(callbacks)?;
        let unit = inputs.unit_key(callbacks, &name, &scope.package);
        let identity = scope.identity(callbacks, &inputs, &unit)?;
        let key = format!("{:016x}", fnv1a_64(&serde_json::to_vec(&identity).ok()?));
        let cache = &callbacks.env.cache_dir;
        let package = cache.join("experimental-mitts-v1").join(&key);
        let object = ridx_format::cache_object_path(cache, &unit);
        let deps = callbacks.env.out_dir.join(".deps");
        Some(Self { scope, inputs, name, suffix, unit, identity, key, package, object, deps, out })
    }

    fn metadata(&self) -> PathBuf {
        self.out.join(format!("lib{}{}.rmeta", self.name, self.suffix))
    }

    fn dep_info(&self) -> PathBuf {
        self.out.join(format!("{}{}.d", self.name, self.suffix))
    }

    fn sidecar(&self) -> PathBuf {
        self.deps.join(format!("{}{}.json", self.name, self.suffix))
    }

    fn sysroot_key(&self) -> String {
        crate::sysroot::compute_sysroot_cas_key_str(None, &self.scope.target)
    }

    // Source positions use normalized text. include_bytes! depends on the raw bytes too.
    fn source_bytes(&self, sources: &Value) -> Option<Value> {
        let files = sources.as_object()?;
        if files.is_empty() {
            return None;
        }
        let mut seen = std::collections::BTreeMap::new();
        for (file, hash) in files {
            let path = self.scope.package.join(file).canonicalize().ok()?;
            if !path.starts_with(&self.scope.package) {
                return None;
            }
            if !seen.contains_key(&path) {
                let bytes = fs::read(&path).ok()?;
                seen.insert(path.clone(), (normalized_source_hash(&bytes), fnv1a_64(&bytes)));
            }
            let expected = hash.as_u64()?;
            let (normalized, raw) = seen[&path];
            if normalized != expected && raw != expected {
                return None;
            }
        }
        serde_json::to_value(seen).ok()
    }

    /// The shard can name files outside its package, including in the sysroot.
    /// A generated file or a reference to a previous checkout rules it out.
    fn shard(&self, generation: &str) -> Option<()> {
        let reader = IndexReader::open(&self.object).ok()?;
        if reader.unit_key() != self.unit || reader.generation() != generation || reader.target_triple() != self.scope.target || reader.crate_name() != self.name {
            return None;
        }
        let mut known = HashSet::new();
        let mut valid = |file: &str| {
            let path = Path::new(file);
            if !path.is_absolute() || !known.insert(file.to_owned()) {
                return true;
            }
            path.canonicalize().is_ok_and(|file| {
                file.starts_with(&self.scope.sysroot) || file.starts_with(self.scope.store.join("sources")) || file.starts_with(self.scope.store.join("git/checkouts"))
            })
        };
        for fid in 0..reader.header().files_count {
            if !valid(reader.get_file(fid)) {
                return None;
            }
        }
        for r in reader.references() {
            if !valid(reader.get_str(r.target_file_offset())) {
                return None;
            }
        }
        Some(())
    }

    /// Keep one self-checked file, committed by rename only after successful rustc.
    /// No old compiler arguments, extern map or output locations are replayed.
    pub(crate) fn save(&self, callbacks: &IndexCallbacks) -> Option<()> {
        let record = read_record(&self.sidecar())?;
        if record["unit_key"] != self.unit
            || record["caught_panics"] != 0
            || record["is_dependency"] != true
            || record["sysroot_cas_key"] != self.sysroot_key()
            || !record["out_dir"].is_null()
            || record["extern_units"] != json!(self.inputs.externs)
            || record["dependencies"] != json!(self.inputs.names)
            || record["compiler_args"] != json!(callbacks.compiler_args)
            || record["run"] != env::var(ridx_format::KEEP_RUN_ENV).ok()?
        {
            return None;
        }
        let mut info = fs::read_to_string(self.dep_info()).ok()?;
        if info.contains(OUTPUT) || info.contains("# env-dep:") {
            return None;
        }
        let source_bytes = self.source_bytes(&record["file_hashes"])?;
        self.shard(record["generation"].as_str()?)?;
        info = info.replace(self.out.to_str()?, OUTPUT);
        let meta = fs::read(self.metadata()).ok()?;
        let workspace = env::var("RIDX_WORKSPACE_ROOT").ok()?;
        if workspace.is_empty() || info.contains(&workspace) || meta.windows(workspace.len()).any(|bytes| bytes == workspace.as_bytes()) {
            return None;
        }
        let header = json!({
            "input":self.identity,"object_hash":hash_file_contents(&self.object)?,
            "generation":record["generation"],"file_hashes":record["file_hashes"],"raw_inputs":source_bytes,
            "enabled_features":record["enabled_features"], "stable_crate_id":record["stable_crate_id"],
            "sysroot_key":record["sysroot_cas_key"],"dep_info":info,
        });
        let mut bytes = serde_json::to_vec(&header).ok()?;
        bytes.push(b'\n');
        bytes.extend(meta);
        // A truncated or damaged header must also be a miss, including the stable crate id.
        bytes.extend_from_slice(&fnv1a_64(&bytes).to_le_bytes());
        fs::create_dir_all(self.package.parent()?).ok()?;
        let tmp = self.package.with_extension(format!("tmp-{}", std::process::id()));
        fs::write(&tmp, bytes).ok()?;
        if fs::rename(&tmp, &self.package).is_err() {
            let _ = fs::remove_file(tmp);
            return None;
        }
        Some(())
    }

    pub(crate) fn restore(&self, callbacks: &IndexCallbacks) -> Option<()> {
        let bytes = fs::read(&self.package).ok()?;
        let (bytes, check) = bytes.split_last_chunk::<8>()?;
        if u64::from_le_bytes(*check) != fnv1a_64(bytes) {
            return None;
        }
        let split = bytes.iter().position(|&b| b == b'\n')?;
        let header: Value = serde_json::from_slice(&bytes[..split]).ok()?;
        let meta = &bytes[split + 1..];
        let sysroot = self.sysroot_key();
        if header["input"] != self.identity || header["sysroot_key"] != sysroot || header["object_hash"] != hash_file_contents(&self.object)? || meta.is_empty() {
            return None;
        }
        if self.source_bytes(&header["file_hashes"])? != header["raw_inputs"] {
            return None;
        }
        self.shard(header["generation"].as_str()?)?;
        let stable = u64::from_str_radix(header["stable_crate_id"].as_str()?, 16).ok()?;
        let info = header["dep_info"].as_str()?.replace(OUTPUT, self.out.to_str()?);
        let sidecar = json!({
            "name":self.name,"version":callbacks.env.pkg_version,"unit_key":self.unit,
            "driver_hash":format!("{:016x}",callbacks.env.driver_hash),"format_version":ridx_format::CURRENT_FORMAT_VERSION,
            "generation":header["generation"],"object_path":self.object,"source_root":self.scope.package,
            "target_kind":"lib","is_dependency":true,"out_dir":Value::Null,"dependencies":self.inputs.names,
            "extern_units":self.inputs.externs,"file_hashes":header["file_hashes"],"compiler_args":callbacks.compiler_args,
            "enabled_features":header["enabled_features"],"target":self.scope.target,"stable_crate_id":header["stable_crate_id"],
            "caught_panics":0,"sysroot_cas_key":sysroot,"restored":true,"restore_key":self.key,
            "run":env::var(ridx_format::KEEP_RUN_ENV).ok()?,
        });
        self.publish(stable, &sidecar, &info, meta)
    }
}
