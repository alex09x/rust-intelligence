/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What an index takes from the cache it shares with others: a file for each dependency, and the index of the standard
//! library. They may be gone: the cache takes gigabytes and is deleted to free the disk, and what nothing used for long
//! goes by itself ([`unused`](super::unused)). The index answered without them then, and every later run found it up to
//! date, comparing the sources alone.

use super::cargo::{compute_sysroot_ld_path, library_path_vars};
use super::last_good::{delete, pick_sidecars};
use super::replace_file::write_replacing;
use ridx_format::{cache_object_path, DependencyShardInfo};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The file of the dependency compiled as `unit_key`: `recorded` where it was written, else in the cache as it is now.
pub(super) fn file_of(recorded: &str, unit_key: &str, cache_dir: &Path) -> Option<PathBuf> {
    [PathBuf::from(recorded), cache_object_path(cache_dir, unit_key)].into_iter().find(|file| file.is_file())
}

/// The first of `dependencies` whose file is gone.
pub(super) fn lost<'a>(dependencies: &'a [DependencyShardInfo], cache_dir: &Path) -> Option<&'a DependencyShardInfo> {
    dependencies.iter().find(|d| file_of(&d.object_path, &d.unit_key, cache_dir).is_none())
}

/// Drops the records of the dependencies whose files the run of the builder that ended did not make again, or each later
/// run would go to the builder for them.
pub(super) fn forget_lost(variant_out_dir: &Path, cache_dir: &Path) {
    let text = |record: &Value, field: &str| record[field].as_str().unwrap_or_default().to_string();
    let is_lost = |record: &Value| record["is_dependency"] == true && file_of(&text(record, "object_path"), &text(record, "unit_key"), cache_dir).is_none();
    delete(variant_out_dir, &pick_sidecars(variant_out_dir, is_lost));
}

/// The directory in the cache with the index of the standard library `key` names.
pub(super) fn library_dir(key: &str, cache_dir: &Path) -> PathBuf {
    cache_dir.join("sysroot").join(key)
}

/// Whether the index of the standard library `key` names is there.
fn has_library(key: &str, cache_dir: &Path) -> bool {
    ridx_format::sysroot::is_whole(&library_dir(key, cache_dir))
}

/// Whether a file the published index of `manifest` takes from the cache is not there now.
pub(crate) fn lacks_any(manifest: &[u8], cache_dir: &Path) -> bool {
    let Ok(manifest) = serde_json::from_slice::<ridx_format::VariantManifest>(manifest) else { return false };
    lost(&manifest.dependency_shards, cache_dir).is_some() || manifest.sysroot_cas_key.is_some_and(|key| !has_library(&key, cache_dir))
}

/// Has the driver make the index of the standard library `key` names when it is not there; whether it is then. For a target
/// whose library is not installed, only a build that compiles it can.
pub(super) fn make_library(key: &str, driver_bin: &Path, target: Option<&str>, cache_dir: &Path) -> bool {
    if !has_library(key, cache_dir) {
        let _turn = super::low_memory::Turn::wait();
        let mut cmd = Command::new(driver_bin);
        // The last one as in a build: it decides which `cfg`s there are.
        cmd.arg("--index-sysroot").env("RIDX_CACHE_DIR", cache_dir).env("RUSTC_BOOTSTRAP", "1");
        cmd.args(target.map(|t| format!("--target={t}")));
        if let Some(ld) = compute_sysroot_ld_path() {
            cmd.envs(library_path_vars().iter().map(|var| (var, &ld)));
        }
        let _ = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    has_library(key, cache_dir)
}

/// Makes the index of the standard library that the published index in `base_out_dir` names again when it is gone, and
/// publishes the index anew, for a server to load it.
pub(super) fn restore_library(base_out_dir: &Path, driver_bin: &Path, cache_dir: &Path) {
    let path = base_out_dir.join("ridx_manifest.json");
    let Some(mut manifest) = fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { return };
    let Some(key) = manifest["sysroot_cas_key"].as_str().filter(|key| !has_library(key, cache_dir)) else { return };
    if !make_library(key, driver_bin, manifest["target"].as_str(), cache_dir) {
        // The next run tries again.
        eprintln!("  Std index      : is gone from the shared cache, and the driver could not make it again");
        return;
    }
    eprintln!("  Std index      : was gone from the shared cache, made again");
    manifest["generation"] = json!(manifest["generation"].as_u64().unwrap_or(0) + 1);
    if let Ok(bytes) = serde_json::to_vec_pretty(&manifest) {
        let _ = write_replacing(&path, &bytes);
    }
}
