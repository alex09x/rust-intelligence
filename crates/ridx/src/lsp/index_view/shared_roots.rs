/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A module included by independent Cargo roots is a separate item in each index.
//! Start at the declaration, even when the first request was at a call in just one crate.

use super::{about, canonicalize_cached, path_to_uri, uri_to_path, Asked, IndexView, LspResult, MultiRootWorkspace, OverlayManager, PositionConverter, World};
use crate::lsp::editing::rename_alias_mod::build_workspace_edit_json;
use crate::lsp::error::LspError;
use crate::lsp::navigation::variable::places_in_text;
use ridx_format::{DefKind, WorkspaceIndex};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

struct Anchor {
    file: PathBuf,
    line: u32,
    col: u32,
    name: String,
    kind: DefKind,
}

impl Anchor {
    fn at(msg: &Value, ws: &WorkspaceIndex, ov: &OverlayManager, conv: &mut PositionConverter) -> Option<Self> {
        let asked = Asked::of(msg);
        let (line, column) = asked.at?;
        let line = line.checked_add(1)?;
        let (line, col) = if let Some(open) = ov.get(&asked.file) {
            let col = open.utf16_col_to_char_col(line, column);
            if open.is_dirty() {
                open.map_live_to_compiled(line, col)?
            } else {
                (line, col)
            }
        } else {
            (line, conv.utf16_col_to_char_col(&asked.file, line, column))
        };
        let d = ws.find_definition_at(&asked.file, line, col)?;
        let file = canonicalize_cached(&d.resolved_path());
        Some(Self { file, line: d.start_line, col: d.start_col, name: d.name.to_owned(), kind: d.kind })
    }

    fn matches(&self, ws: &WorkspaceIndex) -> bool {
        let Some(file) = ridx_format::without_verbatim_prefix(&self.file).to_str() else { return false };
        ws.find_definition_at(file, self.line, self.col).is_some_and(|d| {
            d.name == self.name && d.kind == self.kind && (d.start_line, d.start_col) == (self.line, self.col) && canonicalize_cached(&d.resolved_path()) == self.file
        })
    }

    fn question(&self, msg: &Value, ov: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
        // Keep the canonical path for identity, the editor's drive spelling for its overlay.
        let file = ridx_format::without_verbatim_prefix(&self.file).to_str()?;
        let (uri, line, col) = if let Some(open) = ov.get(file) {
            let (l, c) = if open.is_dirty() { open.map_compiled_to_live(self.line, self.col)? } else { (self.line, self.col) };
            (open.uri.clone(), l, open.char_col_to_utf16_col(l, c))
        } else {
            (path_to_uri(file), self.line, conv.char_col_to_utf16_col(file, self.line, self.col))
        };
        Some(about(msg, &uri, (line.checked_sub(1)?, col)))
    }
}

fn incomplete() -> LspError {
    LspError::request_failed("Cannot rename a shared source: the open workspaces do not agree on every edit".to_string())
}

fn path(uri: &str) -> PathBuf {
    canonicalize_cached(Path::new(&uri_to_path(uri)))
}

/// Local bindings, parameters, lifetimes and labels are resolved in the current text.
/// No index of a sibling package can add a caller of one of these.
fn local_name(msg: &Value, mr: &MultiRootWorkspace, ov: &OverlayManager) -> bool {
    let asked = Asked::of(msg);
    let Some((line, col)) = asked.at else { return false };
    let Some(open) = ov.get(&asked.file) else { return false };
    let line = line.saturating_add(1);
    !places_in_text(mr.doc_ws(msg), open, line, open.utf16_col_to_char_col(line, col)).all.is_empty()
}

fn merge_locations(answers: Vec<(usize, Value)>) -> Value {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (_, answer) in answers {
        for loc in answer.as_array().into_iter().flatten() {
            let Some(uri) = loc["uri"].as_str() else { continue };
            if seen.insert((path(uri), super::place(&loc["range"]["start"]), super::place(&loc["range"]["end"]))) {
                out.push(loc.clone());
            }
        }
    }
    Value::Array(out)
}

/// If two compilations need different edits to one source, neither edit is safe.
fn merge_edits(mr: &MultiRootWorkspace, ov: &OverlayManager, mut answers: Vec<(usize, Value)>) -> LspResult<Value> {
    let mut files = HashMap::<PathBuf, (String, Vec<Value>, BTreeSet<usize>)>::new();
    for (index, answer) in &answers {
        let Some(changes) = answer["changes"].as_object() else {
            // A file move cannot be combined with another root's resource operations.
            let shared = answer["documentChanges"].as_array().into_iter().flatten().any(|edit| {
                [edit["textDocument"]["uri"].as_str(), edit["oldUri"].as_str()].into_iter().flatten().any(|uri| mr.owners(&path(uri)).any(|(other, _, _)| other != *index))
            });
            return if answers.len() == 1 && !shared { Ok(answer.clone()) } else { Err(incomplete()) };
        };
        for (uri, edits) in changes {
            let edits = edits.as_array().ok_or_else(incomplete)?;
            let (_, known, owners) = files.entry(path(uri)).or_insert_with(|| (uri.clone(), edits.clone(), BTreeSet::new()));
            if known.len() != edits.len() || (known != edits && !edits.iter().all(|e| known.contains(e))) {
                return Err(incomplete());
            }
            owners.insert(*index);
        }
    }
    for (file, (_, _, answered)) in &files {
        if mr.owners(file).any(|(owner, _, _)| !answered.contains(&owner)) {
            return Err(incomplete());
        }
    }
    if answers.len() == 1 {
        return Ok(answers.pop().unwrap().1);
    }
    let changes = files.into_values().map(|(uri, edits, _)| (uri, edits)).collect();
    Ok(build_workspace_edit_json(changes, Vec::new(), ov))
}

impl IndexView {
    pub(in crate::lsp) fn answer_in_roots(
        &mut self,
        msg: &Value,
        mr: &mut MultiRootWorkspace,
        ov: &mut OverlayManager,
        conv: &mut PositionConverter,
        shows_references: bool,
    ) -> Option<LspResult<Value>> {
        let answer = self.answer(msg, World { mr, ov, conv }, shows_references)?;
        if !matches!(msg["method"].as_str(), Some("textDocument/references" | "textDocument/rename")) {
            return Some(answer);
        }
        Some(answer.and_then(|first| {
            if (mr.has_unloaded() || mr.len() > 1) && local_name(msg, mr, ov) {
                return Ok(first);
            }
            let result = if mr.len() < 2 { first } else { self.other_owners(msg, first, mr, ov, conv)? };
            if mr.has_unloaded() || msg["method"] == "textDocument/rename" && mr.len() == 1 {
                self.check_owners(msg, &result, mr, ov, conv)?;
            }
            Ok(result)
        }))
    }

    fn check_owners(&mut self, msg: &Value, answer: &Value, mr: &MultiRootWorkspace, ov: &OverlayManager, conv: &mut PositionConverter) -> LspResult<()> {
        let rename = msg["method"] == "textDocument/rename";
        let files: BTreeSet<_> = if rename {
            let changes = answer["changes"].as_object().into_iter().flat_map(|changes| changes.keys()).map(String::as_str);
            let docs = answer["documentChanges"].as_array().into_iter().flatten().filter_map(|e| e["textDocument"]["uri"].as_str().or_else(|| e["oldUri"].as_str()));
            changes.chain(docs).map(path).collect()
        } else {
            mr.doc_ws(msg).and_then(|ws| Anchor::at(msg, ws, ov, conv)).map(|a| a.file).into_iter().collect()
        };
        if files.is_empty() {
            return Ok(());
        }
        let missing = match mr.check_pending(&files, ov) {
            Ok(missing) => missing,
            Err(root) => {
                self.messages.push(format!("{} has no index yet. Uses in computed includes could not be checked.", root.display()));
                return Ok(());
            }
        };
        if let Some((folder, file)) = missing {
            let why = format!("{} has no index yet and may use {}", folder.display(), file.display());
            if rename {
                return Err(LspError::request_failed(format!("Cannot rename: {why}")));
            }
            self.messages.push(format!("References may be incomplete: {why}"));
        } else if rename && mr.len() == 1 && !mr.has_unloaded() {
            if let Some(file) = files.iter().find(|p| !mr.roots().any(|root| p.starts_with(root))) {
                if !local_name(msg, mr, ov) {
                    self.messages.push(format!("{} is outside this workspace. Rename cannot check other packages that use it.", file.display()));
                }
            }
        }
        Ok(())
    }

    fn other_owners(&mut self, msg: &Value, first: Value, mr: &mut MultiRootWorkspace, ov: &mut OverlayManager, conv: &mut PositionConverter) -> LspResult<Value> {
        let Some(ws) = mr.doc_ws(msg) else { return Ok(first) };
        let rename = msg["method"] == "textDocument/rename";
        let index = mr.all_workspaces().position(|w| std::ptr::eq(w, ws)).unwrap();
        let mut answers = vec![(index, first)];
        if let Some(anchor) = Anchor::at(msg, ws, ov, conv) {
            let mut others = Vec::new();
            for (owner, _, other) in mr.owners(&anchor.file).filter(|(i, _, _)| *i != index) {
                if anchor.matches(other) {
                    others.push(owner);
                } else if rename {
                    return Err(incomplete());
                }
            }
            if !others.is_empty() {
                let question = anchor.question(msg, ov, conv).ok_or_else(incomplete)?;
                for owner in others {
                    let mut view = IndexView::default();
                    let result = mr.in_owner(&anchor.file, owner, |mr| view.answer(&question, World { mr, ov, conv }, false).ok_or_else(incomplete)?)?;
                    self.possible.join(view.possible);
                    answers.push((owner, result));
                }
            }
        }
        if rename {
            merge_edits(mr, ov, answers)
        } else if answers.len() == 1 {
            Ok(answers.pop().unwrap().1)
        } else {
            Ok(merge_locations(answers))
        }
    }
}
