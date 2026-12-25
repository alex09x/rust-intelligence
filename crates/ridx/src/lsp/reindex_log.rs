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
        .args(published_options(root))
        .envs(crate::indexer::no_build::envs())
        .envs(crate::indexer::low_memory::envs())
        // The server does it, once it has the index.
        .env("RIDX_CLEAN", "0")
        .env("CARGO_TERM_PROGRESS_WHEN", "always")
        // Cargo asks for a width with `always`; the counts fit in any.
        .env("CARGO_TERM_PROGRESS_WIDTH", "100")
        // The server reads the counts and the errors from it.
        .env("CARGO_TERM_COLOR", "never")
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    cmd
}

/// The build options the published index of `root` was made with, for its next run: without them a workspace indexed
/// with `--all-features` lost the code behind its features on the first save. Whether build scripts run is the server's
/// own setting (`no_build`).
fn published_options(root: &Path) -> Vec<String> {
    let manifest = std::fs::read(root.join("target/ridx/ridx_manifest.json")).ok();
    let Some(m) = manifest.and_then(|b| serde_json::from_slice::<ridx_format::VariantManifest>(&b).ok()) else { return Vec::new() };
    let target = crate::indexer::requested_target(m.requested_target.as_deref(), m.target.as_deref(), root);
    let named = [("package", m.package_filter), ("features", m.features), ("target", target)];
    let flags = [("release", m.profile == "release"), ("no-default-features", m.no_default_features), ("all-features", m.all_features)];
    let named = named.into_iter().filter_map(|(name, value)| Some(format!("--{name}={}", value?)));
    named.chain(flags.into_iter().filter(|(_, on)| *on).map(|(name, _)| format!("--{name}"))).collect()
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
    let mut lines: Vec<&str> = text.lines().flat_map(|l| l.split('\r')).filter(|l| !l.trim_start().starts_with("Building [")).collect();
    // The errors above this line are of a compile without Cargo, which Cargo then did again.
    if let Some(gave_up) = lines.iter().rposition(|l| l.starts_with("[ridx-direct] fallback to Cargo")) {
        lines.drain(..=gave_up);
    }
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

#[cfg(test)]
mod tests {
    use super::published_options;

    #[test]
    fn test_a_run_keeps_the_options_of_the_published_index() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(published_options(root).is_empty(), "no index");
        std::fs::create_dir_all(root.join("target/ridx")).unwrap();
        std::fs::create_dir_all(root.join(".cargo")).unwrap();
        std::fs::write(root.join(".cargo/config.toml"), "[build]\ntarget = \"wasm32-unknown-unknown\"\n").unwrap();
        let of = |manifest: serde_json::Value| {
            std::fs::write(root.join("target/ridx/ridx_manifest.json"), manifest.to_string()).unwrap();
            published_options(root)
        };
        assert!(of(serde_json::json!({ "profile": "dev", "features": null })).is_empty());
        let all = serde_json::json!({ "profile": "release", "features": "a,b", "no_default_features": true, "all_features": true, "package_filter": "p", "target": "t", "requested_target": "t" });
        assert_eq!(of(all), ["--package=p", "--features=a,b", "--target=t", "--release", "--no-default-features", "--all-features"]);
        // The target of `.cargo/config` is no option: it can change there. A manifest before 0.5.1 does not say whose it is.
        assert!(of(serde_json::json!({ "target": "wasm32-unknown-unknown", "requested_target": "" })).is_empty());
        assert!(of(serde_json::json!({ "target": "wasm32-unknown-unknown" })).is_empty());
        assert_eq!(of(serde_json::json!({ "target": "t" })), ["--target=t"]);
    }
}
