/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a compile without Cargo prints. The arguments recorded for a unit ask the compiler for the messages Cargo reads,
//! and `ridx index` showed them as they came: lines of JSON in place of the errors.

use super::libraries::not_found;
use crate::indexer::session_report::{diagnostics_of, json_diagnostics};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

/// How a compile ended.
pub(super) struct Ran {
    pub ok: bool,
    /// What rustc says of a library it did not find (`libraries::not_found`).
    pub not_found: Option<String>,
    /// Whether it says an error at a place in the source.
    pub is_of_the_text: bool,
}

/// `args` with the messages in the JSON [`run`] reads. Cargo asks for it. Mitts has them written as text, and a library
/// rustc did not find was an error like those of the source: the unit's index lost what it takes from that library.
pub(super) fn in_json(args: Vec<String>) -> Vec<String> {
    let asked = args.iter().any(|arg| arg == "--error-format=json") || args.windows(2).any(|pair| pair[0] == "--error-format" && pair[1] == "json");
    if asked {
        args
    } else {
        json_diagnostics(args)
    }
}

/// Runs `cmd` to its end and prints what it wrote to its standard error, the diagnostics as Cargo shows them, each once
/// among the units that share `printed` (a library and its test harness have the same errors). The output waits in the
/// file `log`: a process the compile leaves behind can hold a pipe open.
pub(super) fn run(cmd: &mut Command, log: &Path, printed: &Mutex<HashSet<String>>) -> Ran {
    let Ok(file) = fs::File::create(log) else { return Ran { ok: cmd.status().is_ok_and(|s| s.success()), not_found: None, is_of_the_text: false } };
    let ok = cmd.stderr(file).status().is_ok_and(|s| s.success());
    let stderr = fs::read(log).unwrap_or_default();
    let _ = fs::remove_file(log);
    let messages = if ok { Vec::new() } else { diagnostics_of(&stderr) };
    let not_found = not_found(&messages).map(str::to_string);
    if not_found.is_none() {
        let terminal = std::io::stderr();
        let colors = terminal.is_terminal() && std::env::var_os("NO_COLOR").is_none();
        let text = readable(&stderr, colors, &mut printed.lock().unwrap());
        let _ = terminal.lock().write_all(text.as_bytes());
    }
    Ran { ok, not_found, is_of_the_text: messages.iter().any(is_of_the_text) }
}

/// Whether the diagnostic `message` is an error at a place in the source. One of the arguments has no place, and a crash of
/// the compiler is an `error: internal compiler error`.
fn is_of_the_text(message: &Value) -> bool {
    message["level"] == "error" && message["spans"].as_array().into_iter().flatten().any(|span| span["is_primary"] == true)
}

/// The lines of `stderr` to show: of the compiler's messages (`$message_type`) the diagnostics as it rendered them,
/// without those `printed` has, and every other line as it is.
fn readable(stderr: &[u8], colors: bool, printed: &mut HashSet<String>) -> String {
    let mut out = String::new();
    for line in stderr.split(|&b| b == b'\n').filter(|line| !line.is_empty()) {
        let Some(message) = serde_json::from_slice::<Value>(line).ok().filter(|m| m.get("$message_type").is_some()) else {
            out.push_str(&String::from_utf8_lossy(line));
            out.push('\n');
            continue;
        };
        let Some(rendered) = message["rendered"].as_str() else { continue };
        if printed.insert(rendered.to_string()) {
            out.push_str(&if colors { rendered.to_string() } else { without_colors(rendered) });
        }
    }
    out
}

/// `text` without the sequences that color it (`ESC [ 1 m`).
fn without_colors(text: &str) -> String {
    let mut parts = text.split("\x1b[");
    let first = parts.next().unwrap_or_default().to_string();
    parts.fold(first, |out, part| out + part.split_once('m').map_or(part, |(_, rest)| rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_diagnostics_are_shown_as_text_and_once() {
        let error = r#"{"$message_type":"diagnostic","message":"mismatched types","rendered":"\u001b[1m\u001b[91merror[E0308]\u001b[0m\u001b[1m: mismatched types\u001b[0m\n --> src/lib.rs:2:5\n\n"}"#;
        let artifact = r#"{"$message_type":"artifact","artifact":"/w/target/libw.rmeta","emit":"metadata"}"#;
        let unused = r#"{"$message_type":"unused_extern","lint_level":"force-warn","unused_extern_names":[]}"#;
        let stderr = [artifact.as_bytes(), unused.as_bytes(), error.as_bytes(), b"ridx: indexed w (2 defs)", b"{\"printed\": \"by a macro\"}", b"\xff"].join(&b'\n');
        let mut printed = HashSet::new();
        let rest = "ridx: indexed w (2 defs)\n{\"printed\": \"by a macro\"}\n\u{fffd}\n";
        assert_eq!(readable(&stderr, false, &mut printed), format!("error[E0308]: mismatched types\n --> src/lib.rs:2:5\n\n{rest}"));
        assert_eq!(readable(&stderr, false, &mut printed), rest, "the test harness of the library");
        let colored = readable(error.as_bytes(), true, &mut HashSet::new());
        assert!(colored.starts_with("\x1b[1m\x1b[91merror[E0308]\x1b[0m"), "{colored:?}");
    }

    #[test]
    fn test_the_messages_are_json_whatever_the_builder_asked_for() {
        let args = |format: &[&str]| in_json(["rustc", "lib.rs"].iter().chain(format).map(|arg| arg.to_string()).collect());
        for cargo in [&["--error-format=json", "--json=diagnostic-rendered-ansi,artifacts"][..], &["--error-format", "json"]] {
            assert_eq!(args(cargo)[2..], *cargo);
        }
        assert_eq!(args(&["--color=never"])[2..], ["--error-format=json"]);
        assert_eq!(args(&[])[2..], ["--error-format=json"]);
    }

    #[test]
    fn test_an_error_of_the_text_has_a_place_in_it() {
        let said = |level: &str, spans: Value| is_of_the_text(&serde_json::json!({ "message": "it", "level": level, "spans": spans }));
        let place = serde_json::json!([{ "file_name": "src/lib.rs", "line_start": 3, "is_primary": true }]);
        assert!(said("error", place.clone()));
        assert!(!said("warning", place.clone()) && !said("error: internal compiler error", place));
        assert!(!said("error", serde_json::json!([])), "the root file is gone, or an argument is wrong");
    }

    /// The shell stands in for the driver, which Windows runs from no script.
    #[cfg(unix)]
    #[test]
    fn test_the_outcome_is_the_compiles_own() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("w-1.stderr");
        let started = std::time::Instant::now();
        for (script, ok) in [("(sleep 20 >&2 &); exit 0", true), ("exit 1", false)] {
            assert_eq!(run(Command::new("sh").args(["-c", script]), &log, &Mutex::default()).ok, ok, "{script}");
            assert!(!log.exists(), "{script}");
        }
        assert!(started.elapsed().as_secs() < 10, "waited for a process left behind: {:?}", started.elapsed());
    }
}
