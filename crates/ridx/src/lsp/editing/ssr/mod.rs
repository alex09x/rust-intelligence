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
use rule::{Reading, Rule, Shape};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A reading of the rule with its parsed sides.
pub(crate) struct Parsed<'r> {
    reading: &'r Reading,
    pat: SyntaxTree<'r>,
    pat_root: NodeId,
    rep: SyntaxTree<'r>,
    rep_root: NodeId,
}

impl<'r> Parsed<'r> {
    fn new(reading: &'r Reading) -> Option<Parsed<'r>> {
        let pat = parse(&reading.pattern.source);
        let pat_root = reading.pattern.root(&pat, reading.shape)?;
        let rep = parse(&reading.replacement.source);
        let rep_root = reading.replacement.root(&rep, reading.shape)?;
        Some(Parsed { reading, pat, pat_root, rep, rep_root })
    }
}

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
    let readings: Vec<Parsed> = rule.readings.iter().filter_map(Parsed::new).collect();
    if readings.is_empty() {
        return Err(LspError::invalid_params("The pattern does not parse"));
    }
    if readings.iter().any(|r| rule::placeholder_of(&r.pat, r.pat_root).is_some()) {
        return Err(LspError::invalid_params("A pattern that is only a placeholder matches everything"));
    }
    // Every name of the pattern resolves before any file is read, so one that names nothing, or several things, is
    // refused whether or not a source matches (review of f193e5be).
    let mut targets = resolve::Targets::new(ws, context, context_text);
    for r in &readings {
        for (name, method) in names(&r.pat, r.pat_root) {
            targets.of(&name, method).map_err(LspError::invalid_params)?;
        }
        for (name, _) in names(&r.rep, r.rep_root).into_iter().filter(|(_, method)| !method) {
            targets.of_replacement(&name).map_err(LspError::invalid_params)?;
        }
    }
    // A source names every identifier of the pattern a match must spell as the pattern does, or it holds no match: a
    // path's qualifiers may be spelled otherwise (`f` for `longmod::f`: review of f193e5be).
    let words: Vec<Vec<&str>> = readings.iter().map(|r| required_words(&r.pat, r.pat_root)).collect();
    let mut changes = Vec::new();
    for path in files {
        let Some(text) = text_of(&path, ov) else { continue };
        if !words.iter().any(|w| w.iter().all(|w| text.contains(w))) {
            continue;
        }
        let file = path.to_string_lossy().into_owned();
        let tree = parse(&text);
        let mut run = Run { readings: &readings, tree: &tree, ws, file: &file, fresh: fresh(&path, &text), targets: &mut targets, count: 0 };
        let new_text = run.rewrite(tree.root(), true)?;
        if run.count > 0 && new_text != text {
            // The document's own end, its last line and that line's UTF-16 length, not a line past it (ocr review of
            // aae092ef).
            let last_line = text.matches('\n').count();
            let last_len: usize = text.rsplit('\n').next().unwrap_or("").chars().map(char::len_utf16).sum();
            // An open buffer's version, so a client applying the whole-file text checks it was made of this one (review
            // of f193e5be).
            let version = ov.get(&file).map_or(Value::Null, |o| json!(o.version));
            changes.push(json!({
                "textDocument": { "uri": path_to_uri(&file), "version": version },
                "edits": [{ "range": { "start": { "line": 0, "character": 0 }, "end": { "line": last_line, "character": last_len } }, "newText": new_text }]
            }));
        }
    }
    Ok(json!({ "documentChanges": changes }))
}

/// The names of a pattern that must resolve as written: each outermost path that is no placeholder, each method name.
fn names(pat: &SyntaxTree, root: NodeId) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for id in std::iter::once(root).chain(pat.descendants(root)) {
        match pat.kind(id) {
            K::Path if pat.parent(id).is_none_or(|p| pat.kind(p) != K::Path) && pat.parent(id).is_none_or(|p| rule::placeholder_of(pat, p).is_none()) => {
                out.push((rule::segments(pat, id), false));
            }
            K::MethodCallExpr => {
                if let Some(n) = pat.child(id, K::Name) {
                    out.push((pat.text(n).to_string(), true));
                }
            }
            _ => {}
        }
    }
    out
}

/// The identifiers of a pattern a matching source spells as the pattern does: neither placeholders nor a path's
/// qualifiers (an identifier followed by `::`).
fn required_words<'p>(pat: &'p SyntaxTree, root: NodeId) -> Vec<&'p str> {
    let toks: Vec<_> = pat.tokens_of(root).iter().filter(|t| !t.is_trivia()).collect();
    let mut out = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        let qualifier = toks.get(i + 1).is_some_and(|n| n.kind == T::Colon) && toks.get(i + 2).is_some_and(|n| n.kind == T::Colon);
        let w = t.text(pat.src);
        if t.kind == T::Ident && !qualifier && rule::placeholder(w).is_none() {
            out.push(w);
        }
    }
    out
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
    readings: &'r [Parsed<'r>],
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
            if let Some((reading, bound)) = self.matched(id)? {
                self.count += 1;
                let text = self.replacement(reading, &bound, self.tree.range(id).start)?;
                // The replacement stays one operand where the match was one (`2 * n.wrapping_add(1)` with `$a + $b` is
                // `2 * (n + 1)`: review of f193e5be).
                let needs = self.tree.parent(id).map_or(0, |p| rule::needed(self.tree, p, id));
                return Ok(if rule::precedence_of(&text, self.readings[reading].reading.shape) < needs { format!("({text})") } else { text });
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

    /// The reading `id` matches and what it binds, when its names resolve as the pattern's.
    fn matched(&mut self, id: NodeId) -> LspResult<Option<(usize, Bound)>> {
        'readings: for (i, r) in self.readings.iter().enumerate() {
            if self.tree.kind(id) != r.pat.kind(r.pat_root) {
                continue;
            }
            let mut bound = Bound::default();
            if !matches(&r.pat, r.pat_root, self.tree, id, &mut bound) {
                continue;
            }
            for name in &bound.names {
                let Some(target) = self.targets.of(&name.pattern, name.method).map_err(LspError::invalid_params)? else { continue };
                if !self.fresh {
                    return Err(LspError::invalid_params(format!(
                        "{} changed since it was indexed, so what its `{}` resolves to is not known: save it and let the index catch up",
                        self.file, name.pattern
                    )));
                }
                if resolve::definition_at(self.ws, self.file, self.tree.src, name.at).as_ref() != Some(&target) {
                    continue 'readings;
                }
            }
            return Ok(Some((i, bound)));
        }
        Ok(None)
    }

    /// The replacement of reading `reading` for a match binding `bound`, its placeholders' text rewritten too.
    fn replacement(&mut self, reading: usize, bound: &Bound, at: usize) -> LspResult<String> {
        let shape = self.readings[reading].reading.shape;
        let mut values: BTreeMap<String, (String, u8)> = BTreeMap::new();
        for (name, node) in &bound.placeholders {
            let text = self.rewrite(*node, false)?;
            // Grouped as the text it becomes: a capture rewritten may bind less tightly than it did (review of
            // f193e5be: `0 - $a` of a `saturating_neg` of one).
            let prec = if text == self.tree.text(*node) { rule::precedence(self.tree, *node) } else { rule::precedence_of(&text, shape) };
            values.insert(name.clone(), (text, prec));
        }
        let r = &self.readings[reading];
        let (rep, src) = (&r.rep, r.reading.replacement.source.as_str());
        // Each placeholder of the replacement takes its value, in parentheses where it would not stay one operand; a
        // path the replacement spells as the pattern does keeps the match's own spelling (`m::name(3, 4)` stays
        // `m::name`, where a bare `name` may not be in scope), a string that spells it does not (review of f193e5be).
        let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
        for id in std::iter::once(r.rep_root).chain(rep.descendants(r.rep_root)) {
            if let Some(name) = rule::placeholder_of(rep, id) {
                let (text, prec) = values.get(name).cloned().unwrap_or_default();
                let needs = rep.parent(id).filter(|_| shape == Shape::Expr && id != r.rep_root).map_or(0, |p| rule::needed(rep, p, id));
                edits.push((rep.range(id), if prec < needs { format!("({text})") } else { text }));
            } else if rep.kind(id) == K::Path && rep.parent(id).is_none_or(|p| rep.kind(p) != K::Path) && !rep.descendants(id).any(|d| rep.kind(d) == K::GenericArgList) {
                let spelled = rule::segments(rep, id);
                if let Some(n) = bound.names.iter().find(|n| !n.method && n.pattern == spelled) {
                    if n.written != n.pattern {
                        edits.push((rep.range(id), n.written.clone()));
                    }
                } else if rep.parent(id).is_none_or(|p| rule::placeholder_of(rep, p).is_none()) {
                    // A path only the replacement writes names here what it names in the context, or it is written from
                    // the crate root: `new` of `old($x) ==>> new($x)` may name nothing, or another `new`, in this file
                    // (ocr review of 5bc919ae).
                    if let Some(target) = self.targets.of_replacement(&spelled).map_err(LspError::invalid_params)? {
                        if !self.fresh {
                            return Err(LspError::invalid_params(format!(
                                "{} changed since it was indexed, so what `{spelled}` names in it is not known: save it and let the index catch up",
                                self.file
                            )));
                        }
                        if !resolve::named_in(self.ws, self.file, self.tree, at, &spelled, &target) {
                            let absolute = target
                                .absolute(self.ws.crate_name_for_file(self.file))
                                .ok_or_else(|| LspError::invalid_params(format!("`{spelled}` of the replacement cannot be named from {}: qualify it", self.file)))?;
                            edits.push((rep.range(id), absolute));
                        }
                    }
                }
            }
        }
        edits.sort_by_key(|(r, _)| r.start);
        let at = r.reading.replacement.at.clone();
        let mut out = String::new();
        let mut pos = at.start;
        for (range, text) in edits {
            if range.start < pos {
                continue;
            }
            out.push_str(&src[pos..range.start]);
            out.push_str(&text);
            pos = range.end;
        }
        out.push_str(&src[pos..at.end]);
        Ok(out)
    }
}
