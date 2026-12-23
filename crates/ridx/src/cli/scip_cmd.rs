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
use crate::indexer::{run_indexing, IndexOptions};
use crate::scip_export::export;
use colored::*;
use ridx_format::WorkspaceIndex;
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
    if dir.is_some_and(|d| is_partial(&d)) {
        eprintln!("  warning: part of the workspace did not compile; the file has the crates that built, and the others as this configuration last built them");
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
