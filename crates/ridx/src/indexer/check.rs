/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Runs the check of the workspace whose compiler calls go through the driver.

use super::builder::{lib_and_bin_fallback_args, without_keep_going, IndexBuilder};
use super::cargo_units::{Units, NAME_UNITS};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::SystemTime;

pub(super) struct Check<'a> {
    pub(super) builder: IndexBuilder,
    pub(super) envs: &'a [(String, String)],
    pub(super) work_dir: &'a Path,
    pub(super) cargo_lock_hash: Option<&'a str>,
    /// Whether the index starts with nothing, and Cargo may have compiled units before.
    pub(super) needs_all: bool,
    /// Keeps the end of what the builder prints for the error, and prints nothing.
    pub(super) capture: bool,
}

/// How a check ended.
pub(super) struct Ended {
    pub(super) ok: bool,
    /// For "cargo check exited with ...": `status 101`, or the signal that stopped it.
    pub(super) status: String,
    pub(super) stderr_tail: String,
    /// When it began.
    pub(super) began: SystemTime,
    /// The units it has, when Cargo named them.
    pub(super) units: Option<Units>,
    code: Option<i32>,
}

impl Check<'_> {
    /// The option for packages that ask for a newer rustc than that of the driver, which compiles them whatever they ask for. Not without
    /// a lock file: with this option Cargo would choose the versions of all dependencies otherwise.
    pub(super) fn any_rust_version(&self) -> Option<String> {
        self.cargo_lock_hash.map(|_| super::cargo::ANY_RUST_VERSION.to_string())
    }

    /// Runs the check for the index in `dir`. Cargo may find units compiled that the index needs from the driver, and has them
    /// compiled again then.
    pub(super) fn run(&self, args: &[String], dir: &Path, members: &BTreeMap<String, PathBuf>) -> Result<Ended, String> {
        let ended = self.whole(args)?;
        let Some(units) = &ended.units else { return Ok(ended) };
        let lost = units.lost_in(dir, members, self.needs_all, std::env::var_os("RIDX_NO_DEPS").is_none());
        if lost.is_empty() {
            return Ok(ended);
        }
        eprintln!("  Checked again  : {} units, compiled before for another index", lost.len());
        units.forget(&lost);
        // What the first one compiled is of this run too.
        Ok(Ended { began: ended.began, ..self.whole(args)? })
    }

    fn whole(&self, args: &[String]) -> Result<Ended, String> {
        let ended = self.once(args)?;
        // Exit status 2 is a rejected command line: a Mitts release without `--keep-going`. It stops at the first
        // failed unit, so after a failure the libraries and binaries that unit kept from building are indexed alone.
        if ended.ok || self.builder != IndexBuilder::Mitts || ended.code != Some(2) {
            return Ok(ended);
        }
        let ended = self.once(&without_keep_going(args))?;
        if !ended.ok {
            eprintln!("  warning: mitts check exited with {}; indexing libraries and binaries without the other targets", ended.status);
            let alone = self.once(&lib_and_bin_fallback_args(args))?;
            if !alone.ok {
                eprintln!("  warning: mitts check of libraries and binaries exited with {}", alone.status);
            }
        }
        Ok(ended)
    }

    /// Both the main check and each extra feature group need the driver's output.
    /// A Mitts cache hit skips the driver. A different salt per run would leave
    /// permanent entries that no later check could reuse.
    pub(super) fn command(&self, args: &[String]) -> Command {
        let mut cmd = Command::new(self.builder.program());
        cmd.current_dir(self.work_dir).args(args);
        cmd.envs(self.envs.iter().map(|(name, value)| (name, value)));
        cmd.env_remove("MITTS_RUSTC_WRAPPER_CACHE");
        cmd.env_remove("RIDX_MITTS_SYSROOT");
        if self.builder == IndexBuilder::Mitts && std::env::var("RIDX_MITTS_RESTORE").as_deref() == Ok("1") {
            if let Some(dir) = super::cargo::compute_sysroot_ld_path().and_then(|paths| std::env::split_paths(&paths).next()) {
                if let Some(root) = dir.parent() {
                    cmd.env("RIDX_MITTS_SYSROOT", root);
                }
            }
        }
        cmd
    }

    fn once(&self, args: &[String]) -> Result<Ended, String> {
        let mut cmd = self.command(args);
        if let Some(hash) = self.cargo_lock_hash {
            cmd.env("RIDX_CARGO_LOCK_HASH", hash);
        }
        super::kept_files::tell_given(&mut cmd);
        let names_units = self.builder == IndexBuilder::Cargo;
        if names_units {
            cmd.arg(NAME_UNITS).stdout(Stdio::piped());
        }
        if self.capture {
            cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        let failed = |e: std::io::Error| format!("failed to execute {} check: {e}", self.builder.as_str());
        let began = SystemTime::now();
        let output = cmd.spawn().and_then(|child| child.wait_with_output()).map_err(failed)?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: Vec<&str> = stderr.lines().rev().take(20).collect();
        let stderr_tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
        let units = Units::read(&output.stdout).filter(|_| names_units);
        Ok(Ended { ok: output.status.success(), status: exit_text(&output.status), stderr_tail, began, units, code: output.status.code() })
    }
}

/// `ExitStatus`'s own text says "exit status: 101", which made "exited with status exit status: 101" (prod-code,
/// m=24266).
fn exit_text(status: &ExitStatus) -> String {
    status.code().map_or_else(|| status.to_string(), |code| format!("status {code}"))
}
