/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `ridx/structuralReplace {rule, scope, textDocument, position}`: a structural rewrite, `pattern ==>> replacement`
//! in rust-analyzer's syntax, over the workspace's sources (or the file `scope`), as one whole-file replacement per
//! file it changes (prod-code, issue #39). Matching is on syntax trees, not text: a call over three lines matches,
//! a comment does not. A path or method name of the pattern must resolve, in each match, to what it resolves to in
//! the file `textDocument` (the context). Matches inside macro calls are not rewritten.

mod matcher;
mod resolve;
mod rule;
#[cfg(test)]
mod tests;

use super::safe_delete_fresh::{cached, resolve as resolve_path, text_of};
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use crate::overlay::OverlayManager;
use matcher::{matches, Bound};
use ridx_format::WorkspaceIndex;
use ridx_syntax::{parse, NodeId, SyntaxKind as K, SyntaxTree, TokenKind as T};
use rule::{fill, Rule, Slot};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The answer to `ridx/structuralReplace`: a `WorkspaceEdit` (`documentChanges`, empty when nothing matches), or the
/// reason it is refused.
pub(crate) fn structural_replace(msg: &Value, ws: Option<&WorkspaceIndex>, ov: &OverlayManager) -> LspResult<Value> {
    let p = &msg["params"];
    let rule = Rule::parse(p["rule"].as_str().ok_or_else(|| LspError::invalid_params("Missing rule"))?).map_err(LspError::invalid_params)?;
    let ws = ws.ok_or_else(|| LspError::invalid_params("No index answers this workspace yet"))?;
    let context = uri_to_path(p["textDocument"]["uri"].as_str().ok_or_else(|| LspError::invalid_params("Missing textDocument.uri"))?);
    let hashes = indexed_hashes(ws);
    let fresh = |path: &PathBuf, text: &str| hashes.get(path).is_some_and(|&h| ridx_format::normalized_source_hash(text.as_bytes()) == h);
    let context_path = ridx_format::canonicalize_best_effort(std::path::Path::new(&context));
    let context_text = text_of(&context_path, ov).ok_or_else(|| LspError::invalid_params(format!("Cannot read {context}")))?;
    if !fresh(&context_path, &context_text) {
        return Err(LspError::invalid_params(format!("{context} changed since it was indexed: save it and let the index catch up, or give another context file")));
    }
    let files: Vec<PathBuf> = match p["scope"].as_str().filter(|s| !s.is_empty()) {
        Some(scope) => vec![ridx_format::canonicalize_best_effort(std::path::Path::new(&uri_to_path(scope)))],
        None => hashes.keys().cloned().collect(),
    };
    let pat_tree = parse(&rule.source);
    let pat_root = rule.root(&pat_tree).ok_or_else(|| LspError::invalid_params("The pattern does not parse"))?;
    if matches!(pat_tree.kind(pat_root), K::PathExpr | K::PathType) && rule::placeholder(pat_tree.text(pat_root)).is_some() {
        return Err(LspError::invalid_params("A pattern that is only a placeholder matches everything"));
    }
    // A source names every identifier of the pattern, or it holds no match.
    let words: Vec<&str> = pat_tree.tokens_of(pat_root).iter().filter(|t| t.kind == T::Ident).map(|t| t.text(&rule.source)).filter(|w| rule::placeholder(w).is_none()).collect();
    let mut targets = resolve::Targets::new(ws, context, context_text);
    let mut changes = Vec::new();
    for path in files {
        let Some(text) = text_of(&path, ov) else { continue };
        if !words.iter().all(|w| text.contains(w)) {
            continue;
        }
        let file = path.to_string_lossy().into_owned();
        let tree = parse(&text);
        let mut run = Run { rule: &rule, pat: &pat_tree, pat_root, tree: &tree, ws, file: &file, fresh: fresh(&path, &text), targets: &mut targets, count: 0 };
        let new_text = run.rewrite(tree.root(), true)?;
        if run.count > 0 && new_text != text {
            let lines = text.matches('\n').count() + 1;
            changes.push(json!({
                "textDocument": { "uri": path_to_uri(&file), "version": Value::Null },
                "edits": [{ "range": { "start": { "line": 0, "character": 0 }, "end": { "line": lines, "character": 0 } }, "newText": new_text }]
            }));
        }
    }
    Ok(json!({ "documentChanges": changes }))
}

/// The workspace's sources the index read (not its dependencies' or a toolchain's), canonical, each with the hash of
/// the text it read.
fn indexed_hashes(ws: &WorkspaceIndex) -> BTreeMap<PathBuf, u64> {
    let mut out = BTreeMap::new();
    for (idx, reader) in ws.readers().iter().enumerate() {
        if ws.is_reader_dependency(idx) {
            continue;
        }
        for (raw, hash) in reader.embedded_file_hashes() {
            let Some(path) = resolve_path(ws, idx, &raw) else { continue };
            if hash == 0 || path.extension().is_none_or(|e| e != "rs") || cached(&path) {
                continue;
            }
            out.entry(ridx_format::canonicalize_best_effort(&path)).or_insert(hash);
        }
    }
    out
}

/// One file's rewrite.
struct Run<'r, 't, 'a> {
    rule: &'r Rule,
    pat: &'r SyntaxTree<'r>,
    pat_root: NodeId,
    tree: &'t SyntaxTree<'t>,
    ws: &'a WorkspaceIndex,
    file: &'t str,
    fresh: bool,
    targets: &'r mut resolve::Targets<'a>,
    count: usize,
}

impl Run<'_, '_, '_> {
    /// The text of `id` with each match in it replaced: `id` itself first, unless it is the root.
    fn rewrite(&mut self, id: NodeId, root: bool) -> LspResult<String> {
        if !root {
            if let Some(bound) = self.matched(id)? {
                self.count += 1;
                return self.replacement(&bound);
            }
        }
        let tree = self.tree;
        let range = if root { 0..tree.src.len() } else { tree.range(id) };
        let mut out = String::new();
        let mut at = range.start;
        for child in tree.children(id).collect::<Vec<_>>() {
            let r = tree.range(child);
            // Inside a macro call the tokens are not parsed as Rust: left as written.
            if r.start < at || r.is_empty() || tree.kind(child) == K::MacroCall {
                continue;
            }
            out.push_str(&tree.src[at..r.start]);
            out.push_str(&self.rewrite(child, false)?);
            at = r.end;
        }
        out.push_str(&tree.src[at..range.end]);
        Ok(out)
    }

    /// What `id` binds, when it matches the pattern and its names resolve as the pattern's.
    fn matched(&mut self, id: NodeId) -> LspResult<Option<Bound>> {
        if self.tree.kind(id) != self.pat.kind(self.pat_root) {
            return Ok(None);
        }
        let mut bound = Bound::default();
        if !matches(self.pat, self.pat_root, self.tree, id, &mut bound) {
            return Ok(None);
        }
        for name in &bound.names {
            let Some(target) = self.targets.of(&name.pattern, name.method).map_err(LspError::invalid_params)? else { continue };
            if !self.fresh {
                return Err(LspError::invalid_params(format!(
                    "{} changed since it was indexed, so what its `{}` resolves to is not known: save it and let the index catch up",
                    self.file, name.pattern
                )));
            }
            if resolve::definition_at(self.ws, self.file, self.tree.src, name.at).as_deref() != Some(target.as_str()) {
                return Ok(None);
            }
        }
        Ok(Some(bound))
    }

    /// The replacement for a match binding `bound`, its placeholders' text rewritten too.
    fn replacement(&mut self, bound: &Bound) -> LspResult<String> {
        let mut values: BTreeMap<String, (String, K)> = BTreeMap::new();
        for (name, node) in &bound.placeholders {
            let text = self.rewrite(*node, false)?;
            values.insert(name.clone(), (text, self.tree.kind(*node)));
        }
        // A path the replacement spells as the pattern does keeps the match's own spelling: `m::name(3, 4)` stays
        // `m::name`, where a bare `name` may not be in scope.
        let mut replacement = self.rule.replacement.clone();
        for name in bound.names.iter().filter(|n| !n.method && n.written != n.pattern) {
            replacement = rule::respell(&replacement, &name.pattern, &name.written);
        }
        Ok(fill(&replacement, |name, slot| {
            let Some((text, kind)) = values.get(name) else { return String::new() };
            if slot == Slot::Part && !binds_tightly(*kind) {
                format!("({text})")
            } else {
                text.clone()
            }
        }))
    }
}

/// An expression that stays one operand wherever it is put: a receiver, an operand, a cast's.
fn binds_tightly(kind: K) -> bool {
    matches!(
        kind,
        K::Literal
            | K::PathExpr
            | K::CallExpr
            | K::MethodCallExpr
            | K::FieldExpr
            | K::IndexExpr
            | K::TryExpr
            | K::AwaitExpr
            | K::ParenExpr
            | K::TupleExpr
            | K::ArrayExpr
            | K::MacroCall
            | K::BlockExpr
            | K::RecordExpr
    ) || kind.is_type()
}
