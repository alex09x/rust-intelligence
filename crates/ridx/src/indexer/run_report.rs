/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a run prints for the person who started it: what it is about to index, and what it has indexed.

use super::types::IndexOptions;
use colored::*;
use ridx_format::WorkspaceStats;
use std::path::Path;
use std::time::Duration;

pub(super) struct Start<'a> {
    pub work_dir: &'a Path,
    pub manifest_path: &'a Path,
    pub driver_bin: &'a Path,
    pub variant_out_dir: &'a Path,
    pub variant_id: &'a str,
    pub profile_name: &'a str,
}

impl Start<'_> {
    pub(super) fn print(&self, opts: &IndexOptions) {
        let line = "═══════════════════════════════════════════════════════════════════════".dimmed();
        eprintln!("{line}");
        eprintln!("  {} {}", "RIDX Workspace Indexer:".bold(), self.work_dir.display().to_string().cyan());
        eprintln!("{line}");
        eprintln!("  Work Directory : {}", self.work_dir.display().to_string().green());
        eprintln!("  Manifest Path  : {}", self.manifest_path.display().to_string().green());
        eprintln!("  Driver Binary  : {}", self.driver_bin.display().to_string().green());
        eprintln!("  Index Output   : {}", self.variant_out_dir.display().to_string().green());
        eprintln!("  Active Variant : {}", self.variant_id.cyan().bold());
        eprintln!("  Build Profile  : {}", self.profile_name.cyan());
        if let Some(features) = &opts.features {
            eprintln!("  Features       : {}", features.cyan());
        }
        if opts.no_default_features {
            eprintln!("  No Default Feat: true");
        }
        if opts.all_features {
            eprintln!("  All Features   : true");
        }
        if let Some(target) = &opts.target {
            eprintln!("  Target Triple  : {}", target.cyan());
        }
    }
}

/// `linked` is the number of the shards that the index takes from the shared cache.
pub(super) fn print_end(stats: &WorkspaceStats, linked: usize, elapsed: Duration, variant_id: &str) {
    eprintln!("\n{} Indexed workspace in {:.2} s (active variant: {})", "Success:".green().bold(), elapsed.as_secs_f64(), variant_id.cyan().bold());
    eprintln!(
        "Indexed {} crate(s), {} total definitions, {} references, {} types ({:.2} KB total index size)",
        stats.total_crates.to_string().bold(),
        stats.total_defs.to_string().green(),
        stats.total_refs.to_string().green(),
        stats.total_types.to_string().green(),
        stats.total_bytes as f64 / 1024.0
    );
    if linked > 0 {
        eprintln!("Linked {} external dependency shard(s) from global cache", linked.to_string().cyan().bold());
    }
}
