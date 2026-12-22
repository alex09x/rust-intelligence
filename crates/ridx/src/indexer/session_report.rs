/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the compiler reported in the compiles of a session index (`session`): its diagnostics in rustc's JSON, and the
//! files it is known to have checked, for which no diagnostic means none.

use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;

/// The compiler's report of a session.
#[derive(Debug, Default)]
pub struct CompilerReport {
    /// rustc's JSON diagnostics, of every unit, in the order the units ran.
    pub messages: Vec<Value>,
    /// The unit each of `messages` came from (an index into `units`), when its crate root is known.
    pub message_units: Vec<Option<usize>>,
    /// The units compiled whose crate root is known.
    pub units: Vec<ReportUnit>,
    /// The sources (canonical) of the units that ran their analysis to the end: every error and lint in them is in
    /// `messages`. A unit that stopped first (a parse error, a driver that failed) certifies none of its files.
    pub checked: HashSet<PathBuf>,
    /// The sources of the units that did not run to the end: a unit certifying one of them says nothing of the errors
    /// the other alone would report.
    pub unchecked: HashSet<PathBuf>,
    /// The sources of the units whose diagnostics name files that cannot be told for sure (`paths_untold`): nothing
    /// of the session is said of them, the check of the saved files is.
    pub untold: HashSet<PathBuf>,
    /// The buffers no unit compiled owns, by what it recorded (a file nothing includes): in no crate.
    pub unheld: HashSet<PathBuf>,
    /// The buffers a package's tests may include whose test target is not told for sure (`session_new_tests`): not
    /// compiled, said so.
    pub unresolved: HashSet<PathBuf>,
}

/// A unit a session compiled: its crate root and crate name, which tell its target (a library and its unit tests are
/// one), and the sources it compiled when they are known.
#[derive(Debug, Clone)]
pub struct ReportUnit {
    /// The crate root file (canonical).
    pub root: PathBuf,
    pub crate_name: String,
    pub sources: Option<HashSet<PathBuf>>,
}

/// `args` reporting in rustc's JSON: the format and colour the unit was recorded with go, and the `--json` kinds that say
/// how a diagnostic is rendered. The other kinds stay, though nothing here reads what they add: rustc keys its
/// incremental cache by some of them (`artifacts`, `future-incompat`), and a compile without them deletes the cache the
/// index left, as it does with any other difference it tracks (issue #97).
pub(super) fn json_diagnostics(args: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 2);
    let mut json = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if a == "--json" {
            json.extend(it.next());
        } else if let Some(kinds) = a.strip_prefix("--json=") {
            json.push(kinds.to_string());
        } else if matches!(a.as_str(), "--error-format" | "--color") {
            it.next();
        } else if !(a.starts_with("--error-format=") || a.starts_with("--color=")) {
            out.push(a);
        }
    }
    let kept: Vec<&str> = json.iter().flat_map(|kinds| kinds.split(',')).filter(|kind| !kind.starts_with("diagnostic-")).collect();
    if !kept.is_empty() {
        out.push(format!("--json={}", kept.join(",")));
    }
    out.push("--error-format=json".into());
    out
}

/// The diagnostics among the lines the compiler wrote to its standard error (`$message_type` "diagnostic"). Each line
/// is read on its own, as bytes: one that is not JSON, or not UTF-8 (a proc macro printing anything), costs only itself
/// (review of 2e1fcfb1).
pub(super) fn diagnostics_of(stderr: &[u8]) -> Vec<Value> {
    stderr
        .split(|&b| b == b'\n')
        .filter_map(|l| serde_json::from_slice::<Value>(l).ok())
        .filter(|m| m.get("$message_type").is_none_or(|t| t == "diagnostic") && m.get("spans").is_some())
        .collect()
}

/// Whether the files the diagnostics of a compile with `args` name may not be the files compiled: it remaps source paths
/// (`--remap-path-prefix`), and which files they stand for cannot be told for sure (reviews of 2e1fcfb1 to 710381e0),
/// or it reads arguments from a file (`@path`) that may (review of fb2bed09). A unit compiled so reports nothing of its
/// own and certifies nothing; its files keep the check of the saved files.
pub(super) fn paths_untold(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| a == "--remap-path-prefix" || a.starts_with("--remap-path-prefix=") || a.starts_with('@'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #97: without the kinds recorded besides, rustc deleted the cache of the unit's last compile.
    #[test]
    fn test_the_recorded_format_gives_way_to_json() {
        let json = |recorded: &[&str]| {
            let args = ["rustc", "--error-format", "human"].iter().chain(recorded).chain(&["--color", "always", "--color=never", "--edition=2021", "lib.rs"]);
            json_diagnostics(args.map(|a| a.to_string()).collect())
        };
        let cargo = "--json=diagnostic-rendered-ansi,artifacts,future-incompat,unused-externs-silent";
        assert_eq!(json(&[cargo]), ["rustc", "--edition=2021", "lib.rs", "--json=artifacts,future-incompat,unused-externs-silent", "--error-format=json"]);
        assert_eq!(json(&["--json", "artifacts", "--json=diagnostic-short,timings"]), ["rustc", "--edition=2021", "lib.rs", "--json=artifacts,timings", "--error-format=json"]);
        assert_eq!(json(&["--json=diagnostic-short"]), ["rustc", "--edition=2021", "lib.rs", "--error-format=json"], "rustc takes no empty list");
        assert_eq!(json(&[]), ["rustc", "--edition=2021", "lib.rs", "--error-format=json"]);
    }

    /// Review of 2e1fcfb1: a line that is not UTF-8 lost every diagnostic of the unit.
    #[test]
    fn test_each_line_is_read_on_its_own() {
        let mut stderr = b"warning: \xff not utf-8\n".to_vec();
        stderr.extend_from_slice(br#"{"$message_type":"diagnostic","message":"m","spans":[]}"#);
        stderr.extend_from_slice(b"\n{\"$message_type\":\"artifact\",\"artifact\":\"x\"}\n");
        let d = diagnostics_of(&stderr);
        assert_eq!(d.len(), 1, "{d:?}");
    }

    #[test]
    fn test_a_unit_whose_paths_cannot_be_told_is() {
        let args = |a: &[&str]| -> Vec<String> { a.iter().map(|s| s.to_string()).collect() };
        assert!(paths_untold(&args(&["rustc", "--remap-path-prefix", "/w=/src"])));
        assert!(paths_untold(&args(&["rustc", "--remap-path-prefix=/w=/src"])));
        assert!(paths_untold(&args(&["rustc", "@flags"])), "a response file may remap");
        assert!(!paths_untold(&args(&["@rustc"])), "the program itself is not an argument");
        assert!(!paths_untold(&args(&["rustc", "--edition=2021"])));
    }
}
