/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a rule's names mean: each path or method name of the pattern resolves, as written in the context file, to one
//! definition, and a match counts only where its name resolves to the same one. `name(…)` then rewrites `m::name(…)`
//! too, and leaves alone a call of another function of that name.

use ridx_format::WorkspaceIndex;
use ridx_syntax::{parse, SyntaxKind as K, TokenKind as T};
use std::collections::HashMap;

/// The definition the index gives for the name at byte `at` of `text`, the text of `file` as indexed.
pub(crate) fn definition_at(ws: &WorkspaceIndex, file: &str, text: &str, at: usize) -> Option<String> {
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = text[..at].matches('\n').count() as u32 + 1;
    let col = text[line_start..at].chars().count() as u32 + 1;
    ws.find_definition_at(file, line, col).map(|d| d.path.to_string())
}

/// What each name of the pattern resolves to, worked out once per rule.
pub(crate) struct Targets<'a> {
    ws: &'a WorkspaceIndex,
    context: (String, String),
    known: HashMap<(String, bool), Result<Option<String>, String>>,
}

impl<'a> Targets<'a> {
    /// The names of a rule resolved in `context_file`, whose indexed text is `context_text`.
    pub(crate) fn new(ws: &'a WorkspaceIndex, context_file: String, context_text: String) -> Self {
        Targets { ws, context: (context_file, context_text), known: HashMap::new() }
    }

    /// The definition `name` of the pattern resolves to (a path's text, or a method's name): `Ok(None)` for a
    /// method the context file does not declare, which then matches by its name alone (`$a.unwrap()` rewrites the
    /// `unwrap` of every type, as rust-analyzer's does); `Err` for a path that names nothing, or several things
    /// nothing in the context file tells apart.
    pub(crate) fn of(&mut self, name: &str, method: bool) -> Result<Option<String>, String> {
        let key = (name.to_string(), method);
        if let Some(t) = self.known.get(&key) {
            return t.clone();
        }
        let found = self.in_context(name, method).map(Some).ok_or(()).or_else(|_| if method { Ok(None) } else { self.by_name(name).map(Some) });
        self.known.insert(key, found.clone());
        found
    }

    /// The definition a place of the context file spelling `name` as the pattern does resolves to: its declaration
    /// (`fn name`), a call, a `use`.
    fn in_context(&self, name: &str, method: bool) -> Option<String> {
        let (file, text) = &self.context;
        let tree = parse(text);
        let last = name.rsplit("::").next().unwrap_or(name);
        for id in tree.descendants(tree.root()) {
            let at = match tree.kind(id) {
                // A declaration of that name. A method only by its declaration: a call of it in the context file says
                // which of the methods of that name the call's receiver has, not which the pattern means.
                K::Name if tree.text(id) == last && name == last && (!method || tree.parent(id).is_some_and(|p| tree.kind(p) == K::Fn)) => tree.range(id).start,
                K::Path if !method && super::matcher::segments(&tree, id) == name => {
                    let Some(seg) = tree.children(id).filter(|&c| tree.kind(c) == K::PathSegment).last() else { continue };
                    match tree.own_tokens(seg).find(|(_, t)| matches!(t.kind, T::Ident | T::RawIdent)) {
                        Some((_, t)) => t.start as usize,
                        None => continue,
                    }
                }
                _ => continue,
            };
            if let Some(def) = definition_at(self.ws, file, text, at) {
                return Some(def);
            }
        }
        None
    }

    /// The one definition of the workspace and its dependencies whose path ends as `name` does.
    fn by_name(&self, name: &str) -> Result<String, String> {
        let last = name.rsplit("::").next().unwrap_or(name);
        let tail = format!("::{}", name.trim_start_matches("crate::").trim_start_matches("::"));
        let mut paths: Vec<String> = self.ws.search_symbols(last).iter().filter(|s| s.name == last && s.path.ends_with(&tail)).map(|s| s.path.to_string()).collect();
        paths.sort();
        paths.dedup();
        match paths.as_slice() {
            [one] => Ok(one.clone()),
            [] => Err(format!("`{name}` of the pattern resolves to nothing the index holds; write it as the context file can name it")),
            many => Err(format!("`{name}` of the pattern names {} items ({}); give a context file that names it, or qualify it", many.len(), many.join(", "))),
        }
    }
}
