/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Compiles one unit as the builder compiled it last, by the arguments and the environment its sidecar records.

use super::args::{incremental_dir, sanitize_compiler_args_for_direct};
use super::cutoff::UnitEntry;
use super::waiting::Waiting;
use super::{libraries, messages, units, UnitOutcome};
use crate::indexer::extra_libraries;
use crate::indexer::low_memory::Turn;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

/// What the compiles of a run have in common.
pub(super) struct Compiler<'a> {
    pub units: &'a HashMap<String, UnitEntry>,
    /// The other sidecars of each unit.
    pub aliases: &'a HashMap<String, Vec<PathBuf>>,
    pub driver: &'a Path,
    pub ld_path: Option<&'a str>,
    pub work_dir: &'a Path,
    /// `target/ridx-direct`: the metadata goes to `deps` there, and the incremental cache of a unit that has none of its own
    /// under `target` to `incremental`.
    pub direct_dir: &'a Path,
    pub variant_out_dir: &'a Path,
    pub cache_dir: &'a Path,
    pub lock_hash: Option<&'a str>,
    pub waiting: &'a Waiting,
    /// The units whose text the compiler could not read in the last run.
    pub was_unread: BTreeSet<String>,
    pub turn: &'a Turn,
    /// How many units have an index of this run.
    pub compiled: AtomicUsize,
    /// The diagnostics printed so far.
    pub printed: Mutex<HashSet<String>>,
}

impl Compiler<'_> {
    /// Compiles `unit`, with the libraries whose files are in `here` taken from where this path puts them.
    pub(super) fn compile(&self, unit: &str, here: &HashSet<String>) -> UnitOutcome {
        let Some((crate_name, args, env_vars, _, sidecar)) = self.units.get(unit) else { return UnitOutcome::Failed };
        let to_cargo = |why: &str| {
            eprintln!("[ridx-direct] fallback to Cargo: {why}");
            UnitOutcome::Failed
        };
        if libraries::is_proc_macro(args) {
            return to_cargo(&format!("'{crate_name}' is a proc-macro"));
        }
        // Starting from an empty cache of the direct path's own, the first edit after a Cargo index recompiled every unit
        // from nothing (prod-code, issue #7). A Cargo run after this one finds the cache updated.
        let own_incr = self.direct_dir.join("incremental");
        let incr = incremental_dir(args, self.work_dir, &own_incr);
        let deps = self.direct_dir.join("deps");
        let args = messages::in_json(sanitize_compiler_args_for_direct(args, &deps, incr, here));
        if let Some(why) = libraries::gone(crate_name, &args, self.work_dir).or_else(|| libraries::outdated(crate_name, &args, here, &deps, self.variant_out_dir)) {
            return to_cargo(&why);
        }
        let mut cmd = self.command(&args, env_vars);
        if extra_libraries::is_one(sidecar) {
            cmd.env(ridx_format::RECORD_ONLY_ENV, "1");
        }
        // Compared with its time after the compile, not with the clock: Linux stamps a file with a coarser clock.
        let written = || fs::metadata(sidecar).and_then(|m| m.modified()).ok();
        let is_waited_for = self.waiting.are_for(env_vars.get("CARGO_MANIFEST_DIR"), sidecar, self.was_unread.contains(unit));
        let (started, before) = (Instant::now(), written());
        let ran = messages::run(&mut cmd, &self.direct_dir.join(format!("{unit}.stderr")), &self.printed);
        eprintln!("[ridx-direct] compiled {unit} in {:.1} s", started.elapsed().as_secs_f64());
        let why = ran.not_found.or_else(|| (ran.ok && is_waited_for).then(|| "it compiles now, and a target behind features waits for it".into()));
        if let Some(why) = why {
            // Its index is written, in the first case without what that library gives.
            self.compiled.fetch_add(1, Ordering::SeqCst);
            return to_cargo(&format!("'{crate_name}': {why}"));
        }
        let outcome = if ran.ok {
            UnitOutcome::Built
        } else if written().is_some_and(|t| Some(t) != before) {
            // The driver indexes a workspace crate the compiler stops on (`broken_crate`) and rewrites its sidecar
            // with the hashes of the text it read: the edit fixing it is seen as a change and compiled here too.
            // Cargo would stop on the same errors, after 36 to 40 s on prod-code's workspace (issue #7).
            eprintln!("[ridx-direct] {unit} has errors: indexed as it is");
            UnitOutcome::BuiltWithErrors
        } else if ran.is_of_the_text {
            // An open bracket: there is nothing to index, for Cargo neither.
            eprintln!("[ridx-direct] {unit} cannot be read: it keeps its last index");
            return UnitOutcome::LeftOut;
        } else {
            return to_cargo(&format!("direct rustc execution failed for '{crate_name}'"));
        };
        units::refresh_aliases(sidecar, self.aliases.get(unit).map_or(&[], Vec::as_slice));
        self.compiled.fetch_add(1, Ordering::SeqCst);
        outcome
    }

    /// The driver with `args`, in the environment `env_vars` recorded for the unit.
    fn command(&self, args: &[String], env_vars: &HashMap<String, String>) -> Command {
        let mut cmd = Command::new(self.driver);
        cmd.args(args);
        cmd.envs(crate::indexer::no_build::envs());
        cmd.envs(self.turn.envs());
        cmd.current_dir(self.work_dir);
        cmd.env("RIDX_OUT_DIR", self.variant_out_dir);
        cmd.env("RIDX_CACHE_DIR", self.cache_dir);
        cmd.env("RIDX_WORKSPACE_ROOT", self.work_dir);
        if let Some(lock_hash) = self.lock_hash {
            cmd.env("RIDX_CARGO_LOCK_HASH", lock_hash);
        }
        cmd.env("RUSTC_BOOTSTRAP", "1");
        let target_kinds_file = self.variant_out_dir.join("target_kinds.json");
        if target_kinds_file.is_file() {
            cmd.env("RIDX_TARGET_KINDS_FILE", &target_kinds_file);
        }
        cmd.envs(env_vars);
        // What Cargo set for the unit, which the driver records again.
        cmd.env(ridx_format::UNIT_ENV, env_vars.keys().map(String::as_str).collect::<Vec<_>>().join(","));
        if let Some(ld) = self.ld_path {
            for var in crate::indexer::cargo::library_path_vars() {
                cmd.env(var, ld);
            }
        }
        cmd
    }
}
