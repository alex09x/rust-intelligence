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

use ridx_format::{DefKind, WorkspaceIndex};
use ridx_syntax::{parse, NodeId, SyntaxKind as K, SyntaxTree, TokenKind as T};
use std::collections::HashMap;
use std::path::Path;

/// One definition: its path, for messages, and what tells it from another of the same path (two versions of a
/// dependency: review of f193e5be), the file and place it is declared at.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    pub path: String,
    id: String,
    /// The crate declaring it, as a path names it (`my_dep`), and whether it is a dependency, whose paths the index
    /// keeps with the crate first (`my_dep::a::f`; a workspace crate's are relative to it, `a::f`), when known.
    krate: Option<(String, bool)>,
}

// One definition is one place, whichever lookup found it and its crate.
impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        (&self.path, &self.id) == (&other.path, &other.id)
    }
}
impl Eq for Target {}
impl PartialOrd for Target {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Target {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (&self.path, &self.id).cmp(&(&other.path, &other.id))
    }
}

impl Target {
    fn new(ws: &WorkspaceIndex, path: &str, file: &Path, line: u32, col: u32) -> Target {
        let id = format!("{}:{line}:{col}", ridx_format::canonicalize_best_effort(file).display());
        let f = file.to_string_lossy();
        let idx = ws.reader_index_for_file(&f).or_else(|| ws.candidate_reader_indices_for_file(&f).into_iter().next());
        let krate = idx.and_then(|i| Some((ws.readers().get(i)?.crate_name().replace('-', "_"), ws.is_reader_dependency(i))));
        Target { path: path.to_string(), id, krate }
    }

    /// The path naming it from anywhere in a file of the crate `from`: `crate::a::f` there, `::dep::a::f` elsewhere.
    pub(crate) fn absolute(&self, from: Option<&str>) -> Option<String> {
        let (krate, dep) = self.krate.as_ref()?;
        let krate = krate.as_str();
        let rel = if *dep { self.path.strip_prefix(krate)?.strip_prefix("::")? } else { ridx_format::item_path::to_root(&self.path, krate) };
        Some(if from.map(|f| f.replace('-', "_")).as_deref() == Some(krate) { format!("crate::{rel}") } else { format!("::{krate}::{rel}") })
    }
}

/// The definition the index gives for the name at byte `at` of `text`, the text of `file` as indexed; none for a
/// local binding.
pub(crate) fn definition_at(ws: &WorkspaceIndex, file: &str, text: &str, at: usize) -> Option<Target> {
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = text[..at].matches('\n').count() as u32 + 1;
    let col = text[line_start..at].chars().count() as u32 + 1;
    let d = ws.find_definition_at(file, line, col)?;
    (d.kind != DefKind::Local).then(|| Target::new(ws, d.path, &d.resolved_path(), d.start_line, d.start_col))
}

/// What each name of the pattern resolves to, worked out once per rule.
pub(crate) struct Targets<'a> {
    ws: &'a WorkspaceIndex,
    context: (String, String),
    known: HashMap<(String, bool), Result<Option<Target>, String>>,
}

impl<'a> Targets<'a> {
    /// The names of a rule resolved in `context_file`, whose indexed text is `context_text`.
    pub(crate) fn new(ws: &'a WorkspaceIndex, context_file: String, context_text: String) -> Self {
        Targets { ws, context: (context_file, context_text), known: HashMap::new() }
    }

    /// The definition `name` of the pattern resolves to (a path's text, or a method's name): `Ok(None)` for a
    /// method the context file does not declare, which then matches by its name alone (`$a.unwrap()` rewrites the
    /// `unwrap` of every type, as rust-analyzer's does); `Err` for a path that names nothing, or several things
    /// nothing tells apart.
    pub(crate) fn of(&mut self, name: &str, method: bool) -> Result<Option<Target>, String> {
        match self.lookup(name, method)? {
            None if !method && !Self::primitive(name) => Err(format!("`{name}` of the pattern resolves to nothing the index holds; write it as the context file can name it")),
            found => Ok(found),
        }
    }

    /// What a path only the replacement writes names, resolved as the pattern's are; `Ok(None)` for one naming nothing
    /// the index holds, left as written (ocr review of 5bc919ae).
    pub(crate) fn of_replacement(&mut self, name: &str) -> Result<Option<Target>, String> {
        self.lookup(name, false)
    }

    /// A primitive type (`u8` of `Vec<u8>`) is no item of the index: matched by its name.
    fn primitive(name: &str) -> bool {
        const PRIMITIVES: &[&str] = &[
            "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f16", "f32", "f64", "f128", "Self", "self", "super",
            "crate",
        ];
        PRIMITIVES.contains(&name)
    }

    /// What `name` resolves to, `Ok(None)` for nothing, worked out once.
    fn lookup(&mut self, name: &str, method: bool) -> Result<Option<Target>, String> {
        let key = (name.to_string(), method);
        if let Some(t) = self.known.get(&key) {
            return t.clone();
        }
        if !method && Self::primitive(name) {
            return Ok(None);
        }
        let found = match self.in_context(name, method) {
            Ok(Some(t)) => Ok(Some(t)),
            Err(e) => Err(e),
            Ok(None) if method => Ok(None),
            Ok(None) => self.by_name(name),
        };
        self.known.insert(key, found.clone());
        found
    }

    /// What the places of the context file spelling `name` as the pattern does resolve to: its declarations (`fn
    /// name`), calls, `use`s. Two different definitions there leave the name ambiguous (review of f193e5be).
    fn in_context(&self, name: &str, method: bool) -> Result<Option<Target>, String> {
        let (file, text) = &self.context;
        let tree = parse(text);
        let last = name.rsplit("::").next().unwrap_or(name);
        let mut found: Vec<Target> = Vec::new();
        for id in tree.descendants(tree.root()) {
            let at = match tree.kind(id) {
                // A declaration of that name. A method only by its declaration: a call of it in the context file says
                // which of the methods of that name the call's receiver has, not which the pattern means.
                K::Name if tree.text(id) == last && name == last && (!method || tree.parent(id).is_some_and(|p| tree.kind(p) == K::Fn)) => tree.range(id).start,
                K::Path if !method && super::rule::segments(&tree, id) == name => {
                    let Some(seg) = tree.children(id).filter(|&c| tree.kind(c) == K::PathSegment).last() else { continue };
                    match tree.own_tokens(seg).find(|(_, t)| matches!(t.kind, T::Ident | T::RawIdent)) {
                        Some((_, t)) => t.start as usize,
                        None => continue,
                    }
                }
                _ => continue,
            };
            if let Some(def) = definition_at(self.ws, file, text, at) {
                if !found.contains(&def) {
                    found.push(def);
                }
            }
        }
        match found.len() {
            0 | 1 => Ok(found.pop()),
            n => Err(format!(
                "`{name}` of the pattern names {n} items in the context file ({}); qualify it, or give a context file that names one",
                found.iter().map(|t| t.path.as_str()).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    /// The one definition of the workspace and its dependencies whose path ends as `name` does.
    fn by_name(&self, name: &str) -> Result<Option<Target>, String> {
        let last = name.rsplit("::").next().unwrap_or(name);
        let bare = name.trim_start_matches("crate::").trim_start_matches("::");
        let tail = format!("::{bare}");
        // A workspace crate's paths are kept relative to it (`a::f`), a dependency's with its crate (`dep::a::f`).
        let mut found: Vec<Target> = self
            .ws
            .search_symbols(last)
            .iter()
            .filter(|s| s.name == last && (s.path == bare || s.path.ends_with(&tail)))
            .map(|s| Target::new(self.ws, s.path, &s.resolved_path(), s.span.start_line(), s.span.start_col()))
            .collect();
        found.sort();
        found.dedup();
        match found.as_slice() {
            [one] => Ok(Some(one.clone())),
            [] => Ok(None),
            many => Err(format!(
                "`{name}` of the pattern names {} items ({}); give a context file that names it, or qualify it",
                many.len(),
                many.iter().map(|t| t.path.as_str()).collect::<Vec<_>>().join(", ")
            )),
        }
    }
}

/// Whether `tree`, the text of `file` as indexed, names `target` as `name` in the module holding byte `at`: a path
/// spelled so there that resolves to it. Another module of the file may import another `name`, or none (ocr review
/// of aae092ef).
pub(crate) fn named_in(ws: &WorkspaceIndex, file: &str, tree: &SyntaxTree, at: usize, name: &str, target: &Target) -> bool {
    let module = |id: NodeId| tree.ancestors(id).find(|&a| tree.kind(a) == K::Module);
    let here = module(tree.covering(at));
    tree.descendants(tree.root()).filter(|&id| tree.kind(id) == K::Path && super::rule::segments(tree, id) == name && module(id) == here).any(|id| {
        let Some(seg) = tree.children(id).filter(|&c| tree.kind(c) == K::PathSegment).last() else { return false };
        tree.own_tokens(seg)
            .find(|(_, t)| matches!(t.kind, T::Ident | T::RawIdent))
            .is_some_and(|(_, t)| definition_at(ws, file, tree.src, t.start as usize).as_ref() == Some(target))
    })
}
