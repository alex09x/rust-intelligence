/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What one run of Mitts leaves to the index, and what goes of the runs before. The driver keeps what Mitts deletes (see its
//! `keep`): the generated files the index leads to, and the libraries a unit is compiled against when it is compiled
//! again. Mitts compiles every unit again, with libraries in a directory of the run and some under new names, so the
//! records of an earlier run go, and then the files no record names.

use super::builder::IndexBuilder;
use super::last_good::{pick_sidecars, run_of, set_aside};
use ridx_format::{describe_env, env_name, GIVEN_ENV, KEEP_DIR_ENV, KEEP_DIR_NAME, KEEP_RUN_ENV, STAND_IN_PREFIX};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The directory files are kept in for one index.
pub(super) struct KeptFiles {
    dir: PathBuf,
    /// This run, when it is one of Mitts. Cargo deletes nothing, and needs nothing kept.
    run: Option<String>,
}

impl KeptFiles {
    /// The one of the index in `base_out_dir`. `cargo_target_dir` serves other indexes of `work_dir` too, and one does not
    /// know what another needs.
    pub(super) fn new(builder: IndexBuilder, cargo_target_dir: &Path, base_out_dir: &Path, work_dir: &Path) -> Self {
        let own = work_dir.join("target/ridx");
        let name = if base_out_dir == own.canonicalize().unwrap_or(own) {
            KEEP_DIR_NAME.to_string()
        } else {
            format!("{KEEP_DIR_NAME}-{:016x}", ridx_format::fnv1a_64(base_out_dir.as_os_str().as_encoded_bytes()))
        };
        let run = (builder == IndexBuilder::Mitts).then(|| {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_nanos());
            format!("{}-{now}", std::process::id())
        });
        let kept = Self { dir: cargo_target_dir.join(name), run };
        // A crate that did not compile before may now.
        for file in kept.stand_ins() {
            let _ = fs::remove_file(file);
        }
        kept
    }

    fn stand_ins(&self) -> Vec<PathBuf> {
        files(&self.dir).filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(STAND_IN_PREFIX))).collect()
    }

    /// What tells the driver to keep files, and where.
    pub(super) fn envs(&self) -> Vec<(String, String)> {
        let Some(run) = &self.run else { return Vec::new() };
        vec![(KEEP_DIR_ENV.to_string(), self.dir.display().to_string()), (KEEP_RUN_ENV.to_string(), run.clone())]
    }

    /// Sets the records of earlier runs in `variant_out_dir` aside, when this run wrote any (see `settle_after_check`): a
    /// unit Mitts names otherwise now was in the index once for each run. Done after the check, so that a server started
    /// meanwhile opens the index as it was.
    pub(super) fn set_older_aside(&self, variant_out_dir: &Path) {
        let Some(run) = self.run.as_deref() else { return };
        let mut wrote = false;
        let older = pick_sidecars(variant_out_dir, |record| {
            let now = run_of(record) == Some(run);
            wrote |= now;
            !now
        });
        if wrote {
            set_aside(variant_out_dir, &older);
        }
    }

    /// Deletes the libraries and generated files no record of `variant_out_dir`, the index as published now, names. A unit
    /// that did not build now has its record, and its libraries, from an earlier run.
    pub(super) fn sweep(&self, variant_out_dir: &Path) {
        if !self.dir.is_dir() {
            return;
        }
        let name = self.dir.file_name().unwrap_or_default().to_string_lossy();
        let mut named: HashSet<PathBuf> = HashSet::new();
        for sidecar in files(&variant_out_dir.join(".deps")) {
            let Ok(record) = fs::read_to_string(&sidecar) else { continue };
            // Each mention goes on with `libs/<run>` or `build/<package>`. JSON writes the separator of Windows twice.
            let mentions = record.split(&*name).skip(1);
            named.extend(mentions.map(|rest| rest.split(['/', '\\', '"']).filter(|part| !part.is_empty()).take(2).collect::<PathBuf>()));
        }
        for part in ["libs", "build"] {
            for dir in files(&self.dir.join(part)) {
                if !named.contains(&Path::new(part).join(dir.file_name().unwrap_or_default())) {
                    let _ = fs::remove_dir_all(dir);
                }
            }
        }
        if self.run.is_none() && named.is_empty() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

fn files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path())
}

/// Tells the driver which variables `cmd` starts the builder with, when it keeps files for a run of it. Called when `cmd` has
/// them all.
pub(super) fn tell_given(cmd: &mut Command) {
    let set: Vec<(OsString, Option<OsString>)> = cmd.get_envs().map(|(name, value)| (name.to_os_string(), value.map(OsString::from))).collect();
    if set.iter().any(|(name, _)| name == KEEP_DIR_ENV) {
        cmd.env(GIVEN_ENV, describe_env(overlaid(std::env::vars_os().collect(), set)));
    }
}

/// The environment of a process started from `own` with `set`: a value, or that the variable is not passed on.
fn overlaid(mut own: Vec<(OsString, OsString)>, set: Vec<(OsString, Option<OsString>)>) -> Vec<(OsString, OsString)> {
    own.retain(|(name, _)| !set.iter().any(|(other, _)| env_name(other) == env_name(name)));
    own.extend(set.into_iter().filter_map(|(name, value)| Some((name, value?))));
    own
}

#[cfg(test)]
#[path = "kept_files_tests.rs"]
mod tests;
