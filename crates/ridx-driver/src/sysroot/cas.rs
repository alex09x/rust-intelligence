/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use rustc_middle::ty::TyCtxt;

use super::{extract_sysroot_crate, SysrootExtractStats};

/// Sysroot extraction schema version salt included in `compute_sysroot_cas_key_str`.
/// Bump whenever the set of materialized sysroot items or v5 tables changes
/// (e.g. v2: `alloc::alloc::Global` and `core::alloc::Allocator` default type definitions).
pub const SYSROOT_SCHEMA_VERSION: u32 = 2;

/// Computes the unique deterministic CAS key for a target triple and optional rustc version string:
/// `fnv1a_64(rustc version, target triple, format version, sysroot schema version, driver hash)`.
pub fn compute_sysroot_cas_key_str(version_str: Option<&str>, target_triple: &str) -> String {
    let mut bytes = Vec::new();
    if let Some(v) = version_str.or(rustc_interface::util::rustc_version_str()) {
        bytes.extend_from_slice(v.as_bytes());
    }
    bytes.extend_from_slice(target_triple.as_bytes());
    bytes.extend_from_slice(&ridx_format::CURRENT_FORMAT_VERSION.to_le_bytes());
    bytes.extend_from_slice(&SYSROOT_SCHEMA_VERSION.to_le_bytes());
    bytes.extend_from_slice(&ridx_format::get_driver_hash().to_le_bytes());
    let hash = ridx_format::fnv1a_64(&bytes);
    format!("{:016x}", hash)
}

/// Computes the unique deterministic CAS key for the current sysroot index:
/// `fnv1a_64(rustc version, target triple, format version, driver hash)`.
pub fn compute_sysroot_cas_key(tcx: TyCtxt<'_>) -> String {
    let ver = rustc_interface::util::rustc_version_str().unwrap_or(tcx.sess.cfg_version.as_ref());
    compute_sysroot_cas_key_str(Some(ver), &tcx.sess.opts.target_triple.to_string())
}

/// The directory of the shared cache with the sysroot index `cas_key` names.
pub fn sysroot_dir(cas_key: &str) -> PathBuf {
    ridx_format::resolve_cache_dir().join("sysroot").join(cas_key)
}

/// Ensures sysroot shards (`core.ridx`, `alloc.ridx`, `std.ridx`) are indexed and cached
/// in `sysroot/<cas_key>/` of the shared cache. Uses atomic rename into CAS cache directory.
pub fn ensure_sysroot_indexed<'tcx>(tcx: TyCtxt<'tcx>, sysroot_src: Option<&Path>) -> Vec<(String, SysrootExtractStats)> {
    let cache_dir = sysroot_dir(&compute_sysroot_cas_key(tcx));
    if fs::create_dir_all(&cache_dir).is_err() {
        return Vec::new();
    }

    // Clean up orphaned temporary files from crashed processes. One that runs now has written its own a moment ago.
    let is_orphan = |file: &fs::DirEntry| {
        let is_old = || file.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|since| since.as_secs() > 60 * 60));
        file.file_name().to_string_lossy().contains(".ridx.tmp.") && is_old()
    };
    fs::read_dir(&cache_dir).into_iter().flatten().flatten().filter(is_orphan).for_each(|file| drop(fs::remove_file(file.path())));

    // `core` last: an index opened meanwhile takes none of them without it.
    let shards = ["std", "alloc", "core"].map(|name| (name, cache_dir.join(format!("{name}.ridx"))));
    if shards.iter().all(|(_, shard)| shard.is_file()) && ridx_format::sysroot::is_whole(&cache_dir) {
        return Vec::new();
    }

    let mut results = Vec::new();
    for (crate_name, shard) in shards.iter().filter(|(_, shard)| !shard.is_file()) {
        let Some((mut writer, mut stats)) = extract_sysroot_crate(tcx, crate_name, sysroot_src) else { continue };
        if write_whole(shard, |file| writer.write_to(file)).is_err() && !shard.is_file() {
            return results;
        }
        stats.index_bytes = fs::metadata(shard).map(|m| m.len() as usize).unwrap_or(0);
        results.push((crate_name.to_string(), stats));
    }
    if !results.is_empty() || !ridx_format::sysroot::is_whole(&cache_dir) {
        let parts = shards.iter().filter(|(_, shard)| shard.is_file()).map(|(name, _)| format!("{name}.ridx\n")).collect::<String>();
        let _ = write_whole(&cache_dir.join(ridx_format::sysroot::PARTS), |file| file.write_all(parts.as_bytes()));
    }
    results
}

/// Writes `file` in one step, while others may read it or write the same.
fn write_whole(file: &Path, write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>) -> io::Result<()> {
    let tmp = file.with_extension(format!("ridx.tmp.{}", std::process::id()));
    let written = File::create(&tmp).and_then(|out| {
        let mut out = BufWriter::new(out);
        write(&mut out)?;
        out.into_inner().map(drop).map_err(io::IntoInnerError::into_error)
    });
    let written = written.and_then(|()| fs::rename(&tmp, file));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}
