/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A background run of `ridx index` and its log: how the run starts, and why it failed.

use std::path::Path;
use std::process::{Command, Stdio};

/// Where a background run writes its output, under the workspace root.
pub(crate) const REINDEX_LOG: &str = "target/ridx/reindex.log";

/// `ridx index root`, run in the background. Cargo writes its progress line (`Building [==>  ] 18/22: serde_derive`)
/// only to a terminal unless told to: in the log it says how far the check is, and the client's progress shows it (a
/// first index of a large workspace ran for minutes with nothing moving in Zed's status bar).
pub(crate) fn index_command(exe: &Path, root: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.arg("index")
        .arg(root)
        .envs(crate::indexer::no_build::envs())
        .envs(crate::indexer::low_memory::envs())
        .env("CARGO_TERM_PROGRESS_WHEN", "always")
        // Cargo asks for a width with `always`; the counts fit in any.
        .env("CARGO_TERM_PROGRESS_WIDTH", "100")
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    cmd
}

/// Why a run failed, and where the rest of its output is (prod-code, m=19837: the reason showed only as "ridx index
/// failed"). The reason is the first error Cargo, rustc or ridx wrote (`error: ...`, `error[E0425]: ...` with the place
/// on its next line): the run's own last line, "Error: cargo check exited with status 101", only says that it failed,
/// and an agent reading the status often cannot read the log (prod-code, m=24266: "current package believes it's in a
/// workspace when it's not" was above it). Without one, the last line saying `error`, else the last line written.
pub(crate) fn failure_reason(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    // Cargo's progress line ends with `\r`, and what it writes next follows it on the same line (`index_command`): the
    // lines are those a terminal shows, the progress left out.
    let lines: Vec<&str> = text.lines().flat_map(|l| l.split('\r')).filter(|l| !l.trim_start().starts_with("Building [")).collect();
    let reported = lines.iter().position(|l| l.trim_start().starts_with("error:") || l.trim_start().starts_with("error[")).map(|i| {
        // Cargo's line ends with `:` when the details follow on the lines after it.
        let first = lines[i].trim().trim_end_matches(':');
        match lines.get(i + 1).and_then(|l| l.trim_start().strip_prefix("--> ")) {
            Some(place) => format!("{first} ({})", place.trim()),
            None => first.to_string(),
        }
    });
    let line = reported.or_else(|| {
        let said = lines.iter().rev().find(|l| l.trim_start().to_ascii_lowercase().starts_with("error"));
        said.or_else(|| lines.iter().rev().find(|l| !l.trim().is_empty())).map(|l| l.trim().to_string())
    });
    match line {
        Some(l) => format!("ridx index failed: {} (output in {})", l.chars().take(300).collect::<String>(), log.display()),
        None => format!("ridx index failed; its output is in {}", log.display()),
    }
}
