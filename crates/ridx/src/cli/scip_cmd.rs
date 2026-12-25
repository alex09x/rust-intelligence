/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `ridx scip` command.

use super::resolve::find_enclosing_workspace;
use crate::indexer::direct::coverage::{not_built_here, NOT_BUILT_HERE};
use crate::indexer::direct::published_variant;
use crate::indexer::unfinished::Unfinished;
use crate::indexer::{run_indexing, IndexOptions};
use crate::scip_export::export;
use colored::*;
use ridx_format::{NotIndexed, WorkspaceIndex};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn fail(message: String) -> ! {
    eprintln!("{}: {message}", "Error".red().bold());
    std::process::exit(1);
}

/// Whether the index in `dir` (`target/ridx`) is of a build in which some crate failed.
fn is_partial(dir: &Path) -> bool {
    published_variant(dir).is_some_and(|(_, complete)| !complete) || !not_built_here(&dir.join(NOT_BUILT_HERE)).is_empty()
}

/// Whether the last run for the index in `dir` was stopped.
fn is_unfinished(dir: &Path) -> bool {
    published_variant(dir).is_some_and(|(variant, _)| Unfinished::of(&dir.join(variant)).is_some())
}

/// How many of the targets without an index are named.
const NAMED: usize = 20;

/// Which targets of the workspace the file does not have, as they have no index.
fn without_index(missing: &[NotIndexed]) -> Option<String> {
    let named = missing.iter().take(NAMED).map(|of| format!("`{}` of {} ({}{})", of.target, of.package, of.kind, if of.tests { ", its unit tests" } else { "" }));
    let named = named.collect::<Vec<_>>().join(", ");
    let more = missing.len().checked_sub(NAMED).filter(|more| *more > 0).map(|more| format!(" and {more} more")).unwrap_or_default();
    (!missing.is_empty())
        .then(|| format!("{} target(s) have no index and are not in the file, `not_indexed` in `ridx_manifest.json` has the reasons: {named}{more}", missing.len()))
}

/// The index there is for `root`: its own, or for a member the one of its workspace.
pub(crate) fn open_existing(root: &Path) -> std::io::Result<WorkspaceIndex> {
    WorkspaceIndex::open(root).or_else(|e| match find_enclosing_workspace(root) {
        Some(workspace) if workspace != root => WorkspaceIndex::open(workspace),
        _ => Err(e),
    })
}

/// Brings the index up to date (`options`), or takes the one there is (`no_index`), and writes it to `output`.
pub fn cmd_scip(options: IndexOptions, no_index: bool, output: PathBuf) {
    let root = if options.path.is_file() { options.path.parent().map(PathBuf::from).unwrap_or_default() } else { options.path.clone() };
    let root = ridx_format::canonicalize_best_effort(if root.as_os_str().is_empty() { ".".as_ref() } else { &root });
    let start = Instant::now();
    let published = (!no_index).then(|| run_indexing(options));
    let indexed = start.elapsed();
    let ws = published.as_ref().map_or_else(|| open_existing(&root), |p| WorkspaceIndex::open(&p.variant_out_dir));
    let ws = ws.unwrap_or_else(|e| fail(format!("no index of {}: {e}", root.display())));
    let exporting = Instant::now();
    let done = export(&ws, &root, &output).unwrap_or_else(|e| fail(format!("cannot write {}: {e}", output.display())));
    let dir = published.as_ref().map(|p| p.base_out_dir.clone()).or_else(|| ws.workspace_root().map(|r| r.join("target/ridx")));
    if dir.as_deref().is_some_and(is_unfinished) {
        eprintln!("  warning: the last run of `ridx index` was stopped; the file can lack crates until the next one ends");
    }
    if dir.is_some_and(|d| is_partial(&d)) {
        eprintln!("  warning: part of the workspace did not compile; the file has the crates that built, and the others as this configuration last built them");
    }
    if let Some(missing) = ws.not_indexed().and_then(without_index) {
        eprintln!("  warning: {missing}");
    }
    if !done.other.is_empty() {
        eprintln!("  warning: left out, as they do not compile for this target and these features: {}", done.other.join(", "));
    }
    if !done.changed.is_empty() {
        eprintln!("  warning: {} file(s) changed since they were indexed, or cannot be read, and are left out: {}", done.changed.len(), done.changed.join(", "));
    }
    let index = if no_index { "existing index".to_string() } else { format!("index {:.2} s", indexed.as_secs_f64()) };
    eprintln!(
        "Wrote {}: {} documents, {} occurrences, {} KB ({index}, export {:.2} s)",
        output.display(),
        done.documents,
        done.occurrences,
        done.bytes / 1024,
        exporting.elapsed().as_secs_f64()
    );
    if let Some(published) = &published {
        crate::indexer::unused::clean_after(published);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ridx_format::WhyNotIndexed;

    #[test]
    fn test_the_targets_without_an_index_are_named() {
        let missing = |n: usize| {
            Vec::from_iter((0..n).map(|n| NotIndexed {
                package: "my-app".into(),
                target: format!("t{n}"),
                kind: "bin".into(),
                tests: n == 1,
                reason: WhyNotIndexed::Unknown,
                needs: vec![],
            }))
        };
        assert_eq!(without_index(&missing(0)), None);
        let two = without_index(&missing(2)).unwrap();
        assert!(two.starts_with("2 target(s)") && two.ends_with(": `t0` of my-app (bin), `t1` of my-app (bin, its unit tests)"), "{two}");
        assert!(without_index(&missing(NAMED)).unwrap().ends_with("`t19` of my-app (bin)"));
        assert!(without_index(&missing(NAMED + 3)).unwrap().ends_with("`t19` of my-app (bin) and 3 more"));
    }

    #[test]
    fn test_an_index_of_a_failed_build_is_partial() {
        let dir = std::env::temp_dir().join(format!("ridx_scip_partial_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = |text: &str| std::fs::write(dir.join("ridx_manifest.json"), text).unwrap();
        assert!(!is_partial(&dir), "nothing is known");
        manifest(r#"{"variant_dir": "variants/dev", "complete": true}"#);
        assert!(!is_partial(&dir));
        manifest(r#"{"variant_dir": "variants/dev", "complete": false}"#);
        assert!(is_partial(&dir));
        manifest(r#"{"variant_dir": "variants/dev", "complete": true}"#);
        std::fs::write(dir.join(NOT_BUILT_HERE), r#"["/ws/native"]"#).unwrap();
        assert!(is_partial(&dir), "a package that cannot build here");
        assert!(!is_unfinished(&dir));
        std::fs::create_dir_all(dir.join("variants/dev")).unwrap();
        Unfinished::default().note(&dir.join("variants/dev"));
        assert!(is_unfinished(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
