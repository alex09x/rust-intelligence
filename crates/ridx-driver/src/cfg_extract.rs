/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Extraction of active crate `cfg` predicates, enabled Cargo features, target triple,
//! and `Cargo.lock` provenance hash for `.ridx` shards and per-crate unit keys.

use ridx_format::IndexWriter;
use rustc_middle::ty::TyCtxt;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Resolves the canonical compilation target tuple from `tcx.sess`.
pub(crate) fn effective_target_triple(tcx: TyCtxt<'_>) -> String {
    let raw = tcx.sess.opts.target_triple.tuple();
    if raw.is_empty() {
        rustc_session::config::host_tuple().to_string()
    } else {
        raw.to_string()
    }
}

/// Populates `writer`'s target triple and `CfgEntry` table with what the session is configured with: the built-in cfgs, those of the
/// target's features, and those that the command line gives. Without `include_user_cfgs` only with the built-in ones, for the standard
/// library: its index serves crates with other flags too.
///
/// Returns `(target_triple, sorted_enabled_features)`.
pub(crate) fn populate_crate_cfgs(tcx: TyCtxt<'_>, writer: &mut IndexWriter, include_user_cfgs: bool) -> (String, Vec<String>) {
    let target = effective_target_triple(tcx);
    writer.set_target_triple(&target);

    let mut enabled_features = BTreeSet::new();
    let configured = if include_user_cfgs { tcx.sess.config.clone() } else { rustc_session::config::build_configuration(tcx.sess, Default::default()) };
    for (key, value) in &configured {
        let (key, value) = (key.as_str(), value.as_ref().map(|value| value.as_str()));
        if !include_user_cfgs && key == "test" {
            continue;
        }
        if key == "feature" {
            enabled_features.extend(value.map(str::to_string));
        }
        writer.add_cfg(key, value);
    }
    (target, enabled_features.into_iter().collect())
}

/// Resolves the workspace `Cargo.lock` 16-hex FNV-1a hash from `RIDX_CARGO_LOCK_HASH`,
/// `RIDX_WORKSPACE_ROOT/Cargo.lock`, or ancestor directories of `manifest_dir`.
pub(crate) fn resolve_workspace_cargo_lock_hash(manifest_dir: Option<&Path>) -> Option<String> {
    if let Ok(env_hash) = std::env::var("RIDX_CARGO_LOCK_HASH") {
        let trimmed = env_hash.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Ok(ws_root) = std::env::var("RIDX_WORKSPACE_ROOT") {
        let lock_path = Path::new(&ws_root).join("Cargo.lock");
        if let Ok(bytes) = fs::read(&lock_path) {
            return Some(format!("{:016x}", ridx_format::fnv1a_64(&bytes)));
        }
    }
    let mut cur = manifest_dir;
    for _ in 0..5 {
        let dir = cur?;
        let lock_path = dir.join("Cargo.lock");
        if lock_path.is_file() {
            if let Ok(bytes) = fs::read(&lock_path) {
                return Some(format!("{:016x}", ridx_format::fnv1a_64(&bytes)));
            }
        }
        cur = dir.parent();
    }
    None
}
