/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What is answered in place of an empty list by a workspace without an index: that would read as "there is none".

use super::fresh::response;
use super::reindex::Reindexer;
use super::MultiRootWorkspace;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The requests answered from the index alone: on a root without one, an empty answer would read as "none" (no
/// references, no definition). Hover, completion, symbols, formatting and the rest also answer from the syntax tree.
const INDEX_ONLY: &[&str] = &[
    "textDocument/definition",
    "textDocument/declaration",
    "textDocument/typeDefinition",
    "textDocument/implementation",
    "textDocument/references",
    "textDocument/rename",
    "textDocument/prepareRename",
    "textDocument/prepareCallHierarchy",
    "textDocument/prepareTypeHierarchy",
];

/// The search for symbols in all roots. It names no document.
pub(super) const SYMBOLS: &str = "workspace/symbol";

/// The root that `msg` asks the index of, when no index of it is loaded: the innermost of the roots loaded and those indexed this session
/// holding the file. A loaded outer workspace does not hide a nested one whose index failed, and a root counts as loaded by the index bound
/// to it, not by the workspace root that index records (review of b3d0d293).
fn root_without_index(msg: &Value, mr: &MultiRootWorkspace, reindex: &Reindexer) -> Option<PathBuf> {
    if !INDEX_ONLY.contains(&msg["method"].as_str()?) {
        return None;
    }
    let file = ridx_format::canonicalize_best_effort(Path::new(&super::protocol::uri_to_path(msg["params"]["textDocument"]["uri"].as_str()?)));
    // The roots indexes are bound to, as the index answering a file is chosen: one opened as `W/target/ridx` is bound
    // to `W` (`MultiRootWorkspace::add_root`; reviews of 11a609ef and 3e51faf9).
    let loaded: Vec<PathBuf> = mr.roots().map(Path::to_path_buf).collect();
    let root = loaded.iter().cloned().chain(reindex.roots()).filter(|r| file.starts_with(r)).max_by_key(|r| r.as_os_str().len())?;
    (!loaded.contains(&root)).then_some(root)
}

/// The root and error when `msg` asks the index of a root that has none loaded because its build failed (prod-code,
/// m=19837: `references` answered `[]` there, which reads as no references). A root with an older index loaded answers
/// from it.
pub(super) fn index_failed(msg: &Value, mr: &MultiRootWorkspace, reindex: &Reindexer) -> Option<(PathBuf, String)> {
    let failure = |root: PathBuf| match reindex.status_of(&root) {
        (false, Some(error)) => Some((root, error)),
        _ => None,
    };
    if msg["method"] == SYMBOLS {
        // Not when another root has an index, or is about to get one.
        return reindex.roots().into_iter().filter(|_| mr.is_empty() && first_of_all(mr, reindex).is_none()).find_map(failure);
    }
    failure(root_without_index(msg, mr, reindex)?)
}

/// The `-32803` answer to `msg` when `index_failed`.
pub(super) fn of_failed(msg: &Value, mr: &MultiRootWorkspace, reindex: &Reindexer) -> Option<Value> {
    let (root, error) = index_failed(msg, mr, reindex)?;
    let data = json!({ "reason": "indexFailed", "root": root.display().to_string(), "error": error });
    Some(response(&msg["id"], -32803, format!("no index of {}: its build failed", root.display()), data))
}

/// The root whose first index is being built, when no root has one yet: what a search in all of them waits for.
pub(super) fn first_of_all(mr: &MultiRootWorkspace, reindex: &Reindexer) -> Option<PathBuf> {
    reindex.roots().into_iter().find(|root| mr.is_empty() && reindex.status_of(root).0)
}

/// The `-32803` answer to `msg`, which has waited for the first index of its root, while that is still being built (issue #119).
pub(super) fn of_unfinished(msg: &Value, mr: &MultiRootWorkspace, reindex: &Reindexer) -> Option<Value> {
    let root = if msg["method"] == SYMBOLS { first_of_all(mr, reindex) } else { root_without_index(msg, mr, reindex).filter(|root| reindex.status_of(root).0) }?;
    let building_ms = reindex.staleness_of(&root).1;
    let data = json!({ "reason": "indexBuilding", "root": root.display().to_string(), "buildingForMs": building_ms });
    Some(response(&msg["id"], -32803, format!("the first index of {} is still being built", root.display()), data))
}
