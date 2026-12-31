/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `ridx/status`: the roots of the session, their indexes and sessions, and a document's coverage.

use super::{answering_hash, diagnostics_of, owning_root};
use crate::lsp::folders::Folders;
use crate::lsp::fresh::Coverage;
use crate::lsp::presentation::session_diag::Readiness;
use crate::lsp::session_index::SessionIndexer;
use ridx_format::{DependencyReuse, NotIndexed};
use serde_json::{json, Value};
use std::path::PathBuf;

/// A root, the generation of its index when one is loaded, and the targets that this one has no data for when it tells.
type Root<'a> = (PathBuf, Option<String>, Option<&'a [NotIndexed]>, DependencyReuse);

/// `ridx/status`: every root of the session and its index, and the given document's coverage.
pub fn status(
    msg: &Value,
    folders: &Folders,
    mr: &crate::lsp::MultiRootWorkspace,
    ov: &crate::overlay::OverlayManager,
    reindex: &crate::lsp::reindex::Reindexer,
    session: &SessionIndexer,
    flycheck: &crate::lsp::presentation::flycheck::FlycheckState,
) -> Value {
    // The roots with an index loaded, and the client's folders' and those indexed this session without one, being
    // indexed for the first time or whose first index failed (review of a6909dbe: they were missing, with the reason).
    let mut roots: Vec<Root> = mr
        .all_workspaces()
        .filter_map(|ws| {
            Some((ridx_format::canonicalize_best_effort(ws.workspace_root()?), Some(format!("{}.{}", ws.instance_id(), ws.generation())), ws.not_indexed(), ws.dependency_reuse()))
        })
        .collect();
    for root in folders.roots().into_iter().chain(reindex.roots()) {
        if !roots.iter().any(|(known, ..)| *known == root) {
            roots.push((root, None, None, DependencyReuse::default()));
        }
    }
    roots.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let roots: Vec<Value> = roots
        .into_iter()
        .map(|(root, generation, not_indexed, reuse)| {
            let (building, error) = reindex.status_of(&root);
            let (session_building, session_answers) = session.state_of(&root);
            let (changed, building_ms) = reindex.staleness_of(&root);
            let outdated = reindex.outdated_of(&root);
            let named = |files: &[PathBuf]| files.iter().take(100).map(|p| p.display().to_string()).collect::<Vec<_>>();
            let mut answer = json!({
                "root": root.display().to_string(),
                "indexed": generation.is_some(),
                "generation": generation,
                "building": building,
                // A change recorded that no loaded index covers yet: answers from the index may be of the text before
                // it (prod-code, m=20734).
                // So may those that were just reported and are still being read (prod-code, m=28935). They are recorded before that ends.
                "pendingChanges": reindex.receiving_changes(Some(&root)) || reindex.pending_of(&root),
                // Which files those are (at most 100) and how many, and how long the current run has been going: answers
                // from the loaded index are of the text before them (prod-code #2101).
                "changedFiles": named(&changed),
                "changedFileCount": changed.len(),
                "buildingForMs": building_ms,
                // The files that the last run read and the index is still older than, since a crate of theirs does not
                // compile (issue #119): answers about them are of the last text that did. `null` before a run compared them.
                "outdatedFiles": outdated.as_deref().map(named),
                "outdatedFileCount": outdated.as_ref().map(Vec::len),
                "error": error,
                // The targets that the loaded index has no data for, so that a list of references is known to be short of
                // theirs (issue #156). An index of a version before 0.6.0 does not tell.
                "notIndexed": not_indexed,
                "sessionIndex": { "answers": session_answers, "building": session_building },
            });
            // Of the loaded index: what was restored from a store, and all of its dependency shards (those that cannot be cached too).
            if let Some(reuse) = dependency_reuse(reuse, std::env::var("RIDX_MITTS_RESTORE").is_ok_and(|v| v == "1")) {
                answer["dependencyReuse"] = reuse;
            }
            answer
        })
        .collect();
    let mut out = json!({ "roots": roots });
    if let Some(uri) = msg["params"]["textDocument"]["uri"].as_str() {
        let file = crate::lsp::protocol::uri_to_path(uri);
        // The workspace whose builds the document's diagnostics wait for, as `diagnostics` says (review of 775998ea: a
        // loaded enclosing workspace was idle while the nested one built).
        let root = owning_root(mr, reindex, &file);
        let building = root.as_ref().is_some_and(|r| session.state_of(r).0 || reindex.status_of(r).0);
        let cov = Coverage {
            ov,
            indexed_hash: &|f| answering_hash(mr, f),
            diagnostics: &|f| diagnostics_of(flycheck, ov, mr, reindex, f),
            first_index: &|f| super::first_index_of(f, mr, reindex),
        };
        // Whether the compiler's diagnostics of the buffer's text are known (prod-code, m=20178).
        let diagnostics = match (cov.diagnostics)(&file) {
            Readiness::Ready(v) => json!({ "state": "ready", "version": v }),
            Readiness::Unavailable(v, why) if why.targets.is_empty() => json!({ "state": "unavailable", "version": v, "reason": why.detail }),
            Readiness::Unavailable(v, why) => json!({ "state": "unavailable", "version": v, "reason": why.detail, "targets": why.targets }),
            Readiness::Pending => json!({ "state": "pending", "version": null }),
        };
        out["document"] = match ov.get(&file) {
            Some(o) => json!({ "version": o.version, "coveredVersion": cov.covered_version(&file).flatten(), "building": building, "diagnostics": diagnostics }),
            None => json!({ "version": null, "coveredVersion": null, "building": building, "diagnostics": null }),
        };
        if let Some(location) = mr.moves.live_definition(msg) {
            out["document"]["liveDefinition"] = location;
        }
    }
    out
}

/// `{restored, total}` when the mode is on or the loaded index has restored units, so that the default answer has no new key.
fn dependency_reuse(reuse: DependencyReuse, mode_on: bool) -> Option<Value> {
    (mode_on || reuse.restored > 0).then(|| json!({ "restored": reuse.restored, "total": reuse.total }))
}

#[cfg(test)]
#[path = "fresh_status_tests.rs"]
mod tests;
