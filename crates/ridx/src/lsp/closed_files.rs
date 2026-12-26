/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Documents that are open, and questions about a file that is not. A place in a file that changed on disk since it was indexed is
//! none in the text of the index: for the time of a question such a file is open with the text it has. So is one that is asked about the
//! uses of a name, as only its text tells where a variable is declared, and each that changed and can have uses of an item.

use super::is_new_file;
use super::position_converter::{Moved, OnDisk};
use super::protocol::{path_to_uri, uri_to_path, PositionConverter};
use super::reindex::is_cached_source;
use super::MultiRootWorkspace;
use crate::live::closest_folder;
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{canonicalize_cached, WorkspaceIndex};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// The requests that ask about places in a file.
const QUESTIONS: &[&str] = &[
    "callHierarchy/incomingCalls",
    "callHierarchy/outgoingCalls",
    "codeAction/resolve",
    "codeLens/resolve",
    "textDocument/codeAction",
    "textDocument/codeLens",
    "textDocument/completion",
    "textDocument/declaration",
    "textDocument/definition",
    "textDocument/documentHighlight",
    "textDocument/hover",
    "textDocument/implementation",
    "textDocument/inlayHint",
    "textDocument/moniker",
    "textDocument/prepareCallHierarchy",
    "textDocument/prepareRename",
    "textDocument/prepareTypeHierarchy",
    "textDocument/references",
    "textDocument/rename",
    "textDocument/semanticTokens/full",
    "textDocument/semanticTokens/full/delta",
    "textDocument/semanticTokens/range",
    "textDocument/signatureHelp",
    "textDocument/typeDefinition",
];

/// Those about the uses of a name.
const ABOUT_USES: &[&str] = &["textDocument/documentHighlight", "textDocument/prepareRename", "textDocument/references", "textDocument/rename"];

/// Whether `file` is a source of a library: the index has the items of that, and nothing of where its code uses them.
pub(super) fn is_of_library(ws: &WorkspaceIndex, file: &str) -> bool {
    let units = ws.resolved_reader_file_ids(file);
    if !units.is_empty() {
        return units.iter().all(|&(unit, _)| ws.is_reader_external(unit));
    }
    is_cached_source(Path::new(file)) || crate_around(ws, file).is_some_and(|unit| ws.is_reader_external(unit))
}

/// The crate that `file` is in by its folder: one that it leaves out is in no list of files.
fn crate_around(ws: &WorkspaceIndex, file: &str) -> Option<usize> {
    closest_folder((0..ws.crate_count()).map(|unit| ws.source_root_at(unit)), &canonicalize_cached(Path::new(file)))
}

/// Whether `file` is a source of one of the crates of `ws`.
pub(super) fn has_source(ws: &WorkspaceIndex, file: &str) -> bool {
    !ws.resolved_reader_file_ids(file).is_empty() || crate_around(ws, file).is_some()
}

/// Opens the document `uri` with `text`.
pub(super) fn open_document(uri: &str, text: &str, version: i32, mr: &MultiRootWorkspace, ov: &mut OverlayManager) {
    let file = uri_to_path(uri);
    let ws = mr.find_workspace_for_path(Path::new(&file));
    let recorded = ws.and_then(|ws| ws.source_hash_for_file(&file));
    ov.open_with_source_hash(uri, &file, version, text.to_string(), recorded);
    // Changed on disk since it was indexed: the buffer maps onto the index through the text it was compiled from.
    if ov.get(&file).is_some_and(|document| document.compiled_text.is_none()) {
        if let Some(indexed) = ws.zip(recorded).and_then(|(ws, hash)| ws.source_snapshot(Some(Path::new(&file)), hash)) {
            ov.advance_compiled_baseline(&file, indexed);
        }
    }
    if let Some(ws) = ws {
        super::rebase_new_file(ws, &file, ov);
    }
}

/// The files that are open for a question while no client has them open.
#[derive(Default)]
pub(super) struct ClosedFiles {
    open: Vec<String>,
    /// Those of the last question: the next one is often about the same files.
    last: HashMap<String, DocumentOverlay>,
}

impl ClosedFiles {
    /// Opens the file that `msg` asks about, when no client has it open and the index alone cannot answer. It stays open until
    /// [`Self::close`].
    pub(super) fn open(&mut self, msg: &Value, mr: &MultiRootWorkspace, ov: &mut OverlayManager, conv: &mut PositionConverter) {
        let method = msg["method"].as_str().unwrap_or_default();
        if !QUESTIONS.contains(&method) {
            return;
        }
        let params = &msg["params"];
        let documents = [&params["textDocument"], &params["item"], &params["data"]];
        let Some(uri) = documents.into_iter().find_map(|document| document["uri"].as_str()) else { return };
        let file = uri_to_path(uri);
        let Some(ws) = mr.find_workspace_for_path(Path::new(&file)).filter(|_| ov.get(&file).is_none()) else { return };
        let is_recorded = ws.source_hash_for_file(&file).is_some();
        // One that the index does not have yet is a new module, or none that is known.
        let is_new = !is_recorded && is_new_file(ws, &file, ov);
        // Also of one that no crate compiles.
        let is_about_uses = ABOUT_USES.contains(&method) && (is_recorded || ws.resolved_reader_file_ids(&file).is_empty());
        let moved = match conv.on_disk(ws, &file) {
            OnDisk::Moved(moved) => Some(moved),
            OnDisk::Unknown => None,
            OnDisk::Indexed if is_new || is_about_uses || is_of_library(ws, &file) => None,
            OnDisk::Indexed => return,
        };
        self.open_file((uri, file), moved, is_new, mr, ov);
    }

    /// Opens `files` too, until [`Self::close`].
    pub(super) fn open_beside(&mut self, files: Vec<String>, mr: &MultiRootWorkspace, ov: &mut OverlayManager, conv: &mut PositionConverter) {
        for file in files {
            let Some(ws) = mr.find_workspace_for_path(Path::new(&file)) else { continue };
            let moved = if let OnDisk::Moved(moved) = conv.on_disk(ws, &file) { Some(moved) } else { None };
            let is_new = moved.is_none();
            self.open_file((&path_to_uri(&file), file.clone()), moved, is_new, mr, ov);
        }
    }

    /// `moved`: the text that it has now, beside the one that was indexed. `is_new`: the index does not have the file yet.
    fn open_file(&mut self, (uri, file): (&str, String), moved: Option<Arc<Moved>>, is_new: bool, mr: &MultiRootWorkspace, ov: &mut OverlayManager) {
        let Some(text) = moved.as_ref().map(|moved| moved.now.clone()).or_else(|| std::fs::read_to_string(&file).ok()) else { return };
        // Where the indexed text is not known, that of the last question can be of an index before.
        let is_of_index = |document: &DocumentOverlay| moved.as_ref().map_or(is_new || !document.is_dirty(), |moved| document.compiled_text.as_ref() == Some(&moved.indexed));
        match self.last.remove(&file).filter(|document| document.text == text && is_of_index(document)) {
            Some(document) => ov.insert_overlay(&file, document),
            None => open_document(uri, &text, DocumentOverlay::NOT_OPEN, mr, ov),
        }
        self.open.push(file);
    }

    pub(super) fn close(&mut self, ov: &mut OverlayManager) {
        if !self.open.is_empty() {
            self.last = self.open.drain(..).filter_map(|file| ov.close(&file).map(|document| (file, document))).collect();
        }
    }
}
