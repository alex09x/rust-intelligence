/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! One compiler at a time, for a lower memory peak: `--low-memory` of `ridx index`, `ridx scip` and `ridx lsp`,
//! `RIDX_LOW_MEMORY=1`, or `initializationOptions: {"lowMemory": true}`.
//!
//! Within a run Cargo gets one job and the direct path one unit. Between runs (a background index, the diagnostics, a
//! session index, another workspace or server) each takes its `Turn`, a lock in the cache directory they share. Only
//! runs in this mode take it. What is compiled, and with which arguments, is the same as without the mode.

use std::fs::{File, TryLockError};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const ENV: &str = "RIDX_LOW_MEMORY";
/// `=1` for what a run with the turn starts: a build script that calls ridx would wait for a turn its own run has.
const HELD: &str = "RIDX_LOW_MEMORY_TURN";

static ON: AtomicBool = AtomicBool::new(false);

/// Turns the mode on for this process and the runs it starts.
pub fn turn_on() {
    ON.store(true, Ordering::Relaxed);
}

/// Turns the mode on for an LSP session whose `initialize` params say `initializationOptions: {"lowMemory": true}`.
pub fn from_initialize(params: &serde_json::Value) {
    if asked_for(params) {
        turn_on();
    }
}

fn asked_for(params: &serde_json::Value) -> bool {
    params["initializationOptions"]["lowMemory"] == serde_json::Value::Bool(true)
}

/// Whether the mode is on: turned on, or `RIDX_LOW_MEMORY=1` in the environment.
pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed) || is_set(ENV)
}

fn is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v == "1")
}

/// The environment of a `ridx index` this process starts (none when off).
pub fn envs() -> Vec<(String, String)> {
    envs_of(enabled(), false)
}

fn envs_of(on: bool, held: bool) -> Vec<(String, String)> {
    let one = |name: &str| (name.to_string(), "1".to_string());
    [(on, ENV), (on && held, HELD)].into_iter().filter(|(set, _)| *set).map(|(_, name)| one(name)).collect()
}

/// The arguments a `check` of Cargo or Mitts gets (none when off, so the user's job count stands). One is the least
/// there is, so a lower limit set elsewhere is never raised. Not `CARGO_BUILD_JOBS`: the driver records `CARGO_*`.
pub fn job_args() -> &'static [&'static str] {
    job_args_of(enabled())
}

fn job_args_of(on: bool) -> &'static [&'static str] {
    if on {
        &["--jobs", "1"]
    } else {
        &[]
    }
}

/// At most `jobs` compiles at once: one in this mode.
pub fn at_most(jobs: usize) -> usize {
    at_most_of(enabled(), jobs)
}

fn at_most_of(on: bool, jobs: usize) -> usize {
    if on {
        jobs.min(1)
    } else {
        jobs
    }
}

/// The right to compile, until dropped. Outside the mode it is given at once and holds nothing.
#[must_use]
pub struct Turn {
    _lock: Option<File>,
    on: bool,
}

impl Turn {
    /// Waits for the compiles of other runs to end.
    pub fn wait() -> Self {
        let tell = || eprintln!("  Low memory     : waiting for another compile to finish");
        Self::wait_telling(|| true, tell).unwrap_or(Self { _lock: None, on: true })
    }

    /// The same, given up (`None`) once `wanted` is false.
    pub fn wait_while(wanted: impl Fn() -> bool) -> Option<Self> {
        Self::wait_telling(wanted, || crate::lsp::logger::log_info("low memory: waiting for another compile to finish"))
    }

    /// The turn if no other run has it.
    pub fn take() -> Option<Self> {
        let first = std::cell::Cell::new(true);
        Self::wait_telling(|| first.replace(false), || {})
    }

    fn wait_telling(wanted: impl Fn() -> bool, tell: impl Fn()) -> Option<Self> {
        if !enabled() {
            return Some(Self { _lock: None, on: false });
        }
        Self::wait_in(&ridx_format::resolve_cache_dir(), is_set(HELD), wanted, tell)
    }

    fn wait_in(dir: &Path, held: bool, wanted: impl Fn() -> bool, tell: impl Fn()) -> Option<Self> {
        if held {
            return Some(Self { _lock: None, on: true });
        }
        // With no lock to take, this run still compiles one crate at a time, and says that others may compile too.
        let unlocked = |e: std::io::Error| {
            let why = format!("low memory: other runs may compile at the same time, cannot lock {}: {e}", dir.join(".low-memory.lock").display());
            crate::lsp::logger::log_info(&why);
            eprintln!("  warning: {why}");
            Some(Self { _lock: None, on: true })
        };
        let _ = std::fs::create_dir_all(dir);
        let file = match File::options().read(true).write(true).create(true).truncate(false).open(dir.join(".low-memory.lock")) {
            Ok(file) => file,
            Err(e) => return unlocked(e),
        };
        let mut told = false;
        while wanted() {
            match file.try_lock() {
                Ok(()) => return Some(Self { _lock: Some(file), on: true }),
                Err(TryLockError::Error(e)) => return unlocked(e),
                Err(TryLockError::WouldBlock) => {}
            }
            if !std::mem::replace(&mut told, true) {
                tell();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }

    /// The environment of what this run starts.
    pub fn envs(&self) -> Vec<(String, String)> {
        envs_of(self.on, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn test_nothing_changes_when_off() {
        assert!(job_args_of(false).is_empty() && envs_of(false, true).is_empty());
        assert_eq!((at_most_of(false, 8), at_most_of(false, 1)), (8, 1));
        assert!(!asked_for(&serde_json::json!({})) && !asked_for(&serde_json::json!({ "initializationOptions": { "lowMemory": false } })));
    }

    #[test]
    fn test_one_job_when_on() {
        assert_eq!(job_args_of(true), ["--jobs", "1"]);
        assert_eq!((at_most_of(true, 8), at_most_of(true, 1)), (1, 1));
        assert!(asked_for(&serde_json::json!({ "initializationOptions": { "lowMemory": true } })));
        let names = |held| envs_of(true, held).into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        assert_eq!((names(false), names(true)), (vec![ENV.to_string()], vec![ENV.to_string(), HELD.to_string()]));
    }

    #[test]
    fn test_runs_take_turns() {
        let dir = tempfile::tempdir().unwrap();
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    let turn = Turn::wait_in(dir.path(), false, || true, || ()).unwrap();
                    most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    now.fetch_sub(1, Ordering::SeqCst);
                    drop(turn);
                });
            }
        });
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn test_a_wait_ends_when_nobody_wants_it_and_a_nested_run_does_not_wait() {
        let dir = tempfile::tempdir().unwrap();
        let turn = Turn::wait_in(dir.path(), false, || true, || ()).unwrap();
        let asked = AtomicUsize::new(0);
        assert!(Turn::wait_in(dir.path(), false, || asked.fetch_add(1, Ordering::SeqCst) < 2, || ()).is_none());
        assert!(Turn::wait_in(dir.path(), true, || true, || ()).is_some(), "started by the run that has the turn");
        drop(turn);
        assert!(Turn::wait_in(dir.path(), false, || true, || ()).is_some());
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(Turn::wait_in(&file, false, || true, || ()).is_some_and(|t| t._lock.is_none()), "no lock can be made there: the run goes on");
    }
}
