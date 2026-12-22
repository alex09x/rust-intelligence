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

/// Brings the index up to date (`options`), or takes the one there is (`no_index`), and writes it to `output`.
pub fn cmd_scip(options: IndexOptions, no_index: bool, output: PathBuf) {
    let root = if options.path.is_file() { options.path.parent().map(PathBuf::from).unwrap_or_default() } else { options.path.clone() };
    let root = ridx_format::canonicalize_best_effort(if root.as_os_str().is_empty() { ".".as_ref() } else { &root });
    let start = Instant::now();
    let published = (!no_index).then(|| run_indexing(options));
    let indexed = start.elapsed();
    let ws = WorkspaceIndex::open(published.as_ref().map_or(root.as_path(), |p| &p.variant_out_dir)).unwrap_or_else(|e| fail(format!("no index of {}: {e}", root.display())));
    let exporting = Instant::now();
    let done = export(&ws, &root, &output).unwrap_or_else(|e| fail(format!("cannot write {}: {e}", output.display())));
    let dir = published.map(|p| p.base_out_dir).or_else(|| ws.workspace_root().map(|r| r.join("target/ridx")));
    if dir.is_some_and(|d| is_partial(&d)) {
        eprintln!("  warning: part of the workspace did not compile, so the file covers what the index has: the crates that built, and the last index of those that did not");
    }
    if !done.changed.is_empty() {
        eprintln!("  warning: {} file(s) changed since they were indexed and are left out: {}", done.changed.len(), done.changed.join(", "));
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
