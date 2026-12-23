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
use super::required_features::MITTS_WRAPPER_CACHE_ENV;
use std::path::Path;
use std::process::{Command, ExitStatus};

pub(super) struct Check<'a> {
    pub(super) builder: IndexBuilder,
    pub(super) envs: &'a [(String, String)],
    pub(super) work_dir: &'a Path,
    pub(super) cargo_lock_hash: Option<&'a str>,
    /// Keeps the end of what the builder prints for the error, and prints nothing.
    pub(super) capture: bool,
}

/// How a check ended.
pub(super) struct Ended {
    pub(super) ok: bool,
    /// For "cargo check exited with ...": `status 101`, or the signal that stopped it.
    pub(super) status: String,
    pub(super) stderr_tail: String,
    code: Option<i32>,
}

impl Check<'_> {
    pub(super) fn run(&self, args: &[String]) -> Result<Ended, String> {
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

    fn once(&self, args: &[String]) -> Result<Ended, String> {
        let mut cmd = Command::new(self.builder.as_str());
        cmd.current_dir(self.work_dir).args(args);
        // A unit Mitts takes from its cache does not run the driver, and would be missing from the index.
        cmd.env_remove(MITTS_WRAPPER_CACHE_ENV);
        cmd.envs(self.envs.iter().map(|(name, value)| (name, value)));
        if let Some(hash) = self.cargo_lock_hash {
            cmd.env("RIDX_CARGO_LOCK_HASH", hash);
        }
        super::kept_files::tell_given(&mut cmd);
        let failed = |e: std::io::Error| format!("failed to execute {} check: {e}", self.builder.as_str());
        let (status, stderr_tail) = if self.capture {
            let output = cmd.output().map_err(failed)?;
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: Vec<&str> = stderr.lines().rev().take(20).collect();
            (output.status, tail.into_iter().rev().collect::<Vec<_>>().join("\n"))
        } else {
            (cmd.status().map_err(failed)?, String::new())
        };
        Ok(Ended { ok: status.success(), status: exit_text(&status), stderr_tail, code: status.code() })
    }
}

/// `ExitStatus`'s own text says "exit status: 101", which made "exited with status exit status: 101" (prod-code,
/// m=24266).
fn exit_text(status: &ExitStatus) -> String {
    status.code().map_or_else(|| status.to_string(), |code| format!("status {code}"))
}
