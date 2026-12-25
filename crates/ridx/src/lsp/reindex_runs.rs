/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The runs of `ridx index` that are going in the background. They end with the server: without that a first index of a large workspace went
//! on for minutes after the editor was closed (issue #119). The next session goes on where they stopped.

use std::collections::HashSet;
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

/// Has the process id of the server in the environment of its runs.
const SERVER: &str = "RIDX_RUN_OF_SERVER";

#[derive(Default)]
struct State {
    /// The processes, each the first of a group with the builder and its compilers.
    processes: HashSet<u32>,
    /// Whether the server ends. None is started after that.
    is_over: bool,
}

#[derive(Default, Clone)]
pub(crate) struct Runs(Arc<Mutex<State>>);

impl Runs {
    /// Runs `command` to its end. Whether it succeeded, or `None` when the server is about to end.
    pub fn run(&self, mut command: Command) -> Option<bool> {
        command.env(SERVER, std::process::id().to_string());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.is_over {
            return None;
        }
        let Ok(mut child) = command.spawn() else { return Some(false) };
        state.processes.insert(child.id());
        drop(state);
        let ended = child.wait();
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.processes.remove(&child.id());
        (!state.is_over).then(|| ended.is_ok_and(|status| status.success()))
    }

    fn end(&self) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.is_over = true;
        state.processes.drain().for_each(end_group);
    }
}

/// Ends the runs when it goes, however the server came to its end.
pub(crate) struct EndWithServer(pub Runs);

impl Drop for EndWithServer {
    fn drop(&mut self) {
        self.0.end();
    }
}

/// Ends this run, with all that it started, once the server that it is of is gone: one that was killed cannot do it.
pub(crate) fn end_with_server() {
    let server = std::env::var(SERVER).ok().and_then(|id| id.parse::<u32>().ok());
    // It is not for what a build script starts.
    std::env::remove_var(SERVER);
    // Windows does not say that a parent is gone.
    #[cfg(unix)]
    if let Some(server) = server {
        std::thread::spawn(move || loop {
            if std::os::unix::process::parent_id() != server {
                end_group(std::process::id());
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        });
    }
    #[cfg(not(unix))]
    let _ = server;
}

/// Ends the process `id` and all that it started.
fn end_group(id: u32) {
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        // Not one that a build script can ignore.
        const SIGKILL: i32 = 9;
        if let Some(group) = i32::try_from(id).ok().filter(|&id| id > 1) {
            // SAFETY: takes two numbers. The group is that of a child that was not waited for.
            unsafe { kill(-group, SIGKILL) };
        }
    }
    #[cfg(windows)]
    let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &id.to_string()]).output();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Whether the process `id` runs. One that ended is there until its parent looks at it.
    fn is_running(id: &str) -> bool {
        let script = format!("kill -0 {id} 2>/dev/null && case \"$(ps -o stat= -p {id} 2>/dev/null)\" in Z*) exit 1;; esac");
        Command::new("sh").args(["-c", &script]).status().unwrap().success()
    }

    #[test]
    fn a_run_ends_with_the_server_and_so_does_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let runs = Runs::default();
        let shell = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]).current_dir(dir.path());
            command
        };
        assert_eq!((runs.run(shell("exit 0")), runs.run(shell("exit 3"))), (Some(true), Some(false)));
        let (going, command) = (runs.clone(), shell("(sleep 60; echo late > late) & echo $! > started; wait"));
        let run = std::thread::spawn(move || going.run(command));
        let began = Instant::now();
        let started = || std::fs::read_to_string(dir.path().join("started")).ok().and_then(|id| id.trim().parse::<i32>().ok());
        while started().is_none() {
            assert!(began.elapsed() < Duration::from_secs(20), "it did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(EndWithServer(runs.clone()));
        assert_eq!(run.join().unwrap(), None);
        // The shell that it started is gone too.
        let is_there = || is_running(&started().unwrap().to_string());
        while is_there() {
            assert!(began.elapsed() < Duration::from_secs(20), "what it started goes on");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(runs.run(shell("echo again > again")), None);
        assert!(!dir.path().join("again").exists());
    }
}
