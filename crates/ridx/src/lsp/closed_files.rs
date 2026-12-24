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
//! none in the text of the index: for the time of a question such a file is open with the text it has.

use super::protocol::{uri_to_path, PositionConverter};
use super::MultiRootWorkspace;
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::is_source_of;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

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
}

/// What a file has on disk: its time and length, the hash that the index has of it, and whether it is that text.
struct Seen {
    stamp: (SystemTime, u64),
    indexed: u64,
    is_indexed: bool,
}

/// The files that were asked about while they were not open.
#[derive(Default)]
pub(super) struct ClosedFiles {
    seen: HashMap<String, Seen>,
    /// The one that is open for the question being answered.
    asked: Option<String>,
    /// The last one that was: the next question is often about the same file.
    last: Option<(String, DocumentOverlay)>,
}

impl ClosedFiles {
    /// Opens the file that `msg` asks about, when no client has it open and its text is not the one that was indexed. It stays open
    /// until [`Self::close`].
    pub(super) fn open(&mut self, msg: &Value, mr: &MultiRootWorkspace, ov: &mut OverlayManager, conv: &mut PositionConverter) {
        if !msg["method"].as_str().is_some_and(|method| QUESTIONS.contains(&method)) {
            return;
        }
        let params = &msg["params"];
        let documents = [&params["textDocument"], &params["item"], &params["data"]];
        let Some(uri) = documents.into_iter().find_map(|document| document["uri"].as_str()) else { return };
        let file = uri_to_path(uri);
        if ov.get(&file).is_some() || self.is_indexed(&file, mr, conv) != Some(false) {
            return;
        }
        match self.last.take_if(|(last, _)| *last == file) {
            Some((_, document)) => ov.insert_overlay(&file, document),
            None => {
                let Ok(text) = fs::read_to_string(&file) else { return };
                open_document(uri, &text, DocumentOverlay::NOT_OPEN, mr, ov);
            }
        }
        self.asked = Some(file);
    }

    pub(super) fn close(&mut self, ov: &mut OverlayManager) {
        if let Some(file) = self.asked.take() {
            self.last = ov.close(&file).map(|document| (file, document));
        }
    }

    /// Whether the text of `file` is the one that was indexed; `None` when no index has the file.
    fn is_indexed(&mut self, file: &str, mr: &MultiRootWorkspace, conv: &mut PositionConverter) -> Option<bool> {
        let indexed = mr.source_hash_for_file(file)?;
        let meta = fs::metadata(file).ok()?;
        let stamp = (meta.modified().ok()?, meta.len());
        if let Some(seen) = self.seen.get(file).filter(|seen| seen.stamp == stamp && seen.indexed == indexed) {
            return Some(seen.is_indexed);
        }
        conv.invalidate(file);
        self.last.take_if(|(last, _)| last == file);
        let is_indexed = is_source_of(indexed, &fs::read(file).ok()?);
        self.seen.insert(file.to_string(), Seen { stamp, indexed, is_indexed });
        Some(is_indexed)
    }
}
