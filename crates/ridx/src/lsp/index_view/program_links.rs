/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Direct calls through a file module of a program that has no compiler unit yet.
use super::calls::{function_around, is_called, is_value};
use super::moved_modules::{Lines, Names};
use super::places::{place_at, range, span};
use super::uses::{text_of, uri_of};
use super::{byte_at, Asked, IndexView, World};
use ridx_format::{canonicalize_cached, raw_names, WorkspaceIndex};
use ridx_syntax::{SyntaxKind as K, SyntaxTree};
use serde_json::{json, Value};
use std::path::Path;

fn declaration(tree: &SyntaxTree<'_>, name: &str) -> Option<usize> {
    let mut names =
        tree.children(tree.root()).filter(|&node| tree.kind(node) == K::Fn).filter_map(|node| tree.child(node, K::Name)).filter(|&n| raw_names::is_token_of(tree.text(n), name));
    let n = names.next()?;
    names.next().is_none().then(|| tree.range(n).start)
}

/// A path from the root, including a call in an assertion's token tree.
fn qualifier<'a>(t: &SyntaxTree<'a>, at: usize) -> Option<&'a str> {
    if !is_called(t, at) && !is_value(t, at) {
        return None;
    }
    let token = t.tokens.get(t.tokens.partition_point(|token| (token.start as usize) < at))?;
    if token.start as usize != at || t.src[token.end as usize..].trim_start().starts_with("::") {
        return None;
    }
    let head = t.src[..at].trim_end().strip_suffix("::")?.trim_end();
    let word = raw_names::token_at(head, head.len())?;
    if word.end != head.len() {
        return None;
    }
    let outer = head[..word.start].trim_end().strip_suffix("::").map(str::trim_end);
    let explicit = if let Some(before) = outer {
        let key = raw_names::token_at(before, before.len())?;
        if before[..key.start].trim_end().ends_with("::") {
            return None;
        }
        match &before[key] {
            "crate" => return Some(raw_names::of_token(&head[word])),
            "self" => true,
            _ => return None,
        }
    } else {
        false
    };
    let name = raw_names::of_token(&head[word]);
    for scope in t.ancestors(t.covering(at)) {
        if matches!(t.kind(scope), K::Module | K::MacroRules) {
            return None;
        }
        if explicit || t.kind(scope) != K::BlockExpr {
            continue;
        }
        for item in t.children(scope) {
            if t.kind(item) == K::Use
                && ridx_syntax::use_leaves(t, item)
                    .into_iter()
                    .any(|leaf| leaf.alias.or_else(|| leaf.path.last().cloned()).is_some_and(|r| raw_names::is_token_of(&t.src[r], name)))
            {
                return None;
            }
            if t.child(item, K::Name).is_some_and(|n| raw_names::is_token_of(t.text(n), name)) {
                return None;
            }
        }
    }
    Some(name)
}

impl IndexView {
    fn programs(&mut self, ws: &WorkspaceIndex, world: &mut World<'_>) -> std::collections::BTreeSet<std::path::PathBuf> {
        let mut roots = self.new_roots(ws, world);
        for file in world.ov.open_file_paths() {
            let path = Path::new(&file);
            if path.ends_with("src/main.rs") && ws.compiled_hash(&file).is_none() && path.ancestors().nth(2).is_some_and(|dir| dir.join("Cargo.toml").is_file()) {
                roots.insert(path.to_owned());
            }
        }
        roots
    }
    pub(in crate::lsp) fn definition(&mut self, msg: &Value, mut world: World<'_>) -> Value {
        let known = crate::lsp::navigation::handle_definition(msg, world.mr.doc_ws(msg), world.ov, world.conv);
        if !known.is_null() {
            return known;
        }
        self.program_item(msg, &mut world, false).unwrap_or(known)
    }
    fn modules_of(&self, ws: &WorkspaceIndex, world: &World<'_>, root: &Path, text: &str) -> Vec<(String, String)> {
        let tree = ridx_syntax::parse(text);
        let mut modules = Vec::new();
        let names = Names::new(ws, world);
        let real = canonicalize_cached(root);
        self.each_line_now(ws, &Lines::of_root(root), world, |line| {
            if line.by != real {
                return;
            }
            let Some(word) = raw_names::token_at(text, line.at) else {
                return;
            };
            let node = tree.covering(word.start);
            if !tree.parent(node).is_some_and(|n| tree.kind(n) == K::Module && tree.parent(n) == Some(tree.root())) {
                return;
            }
            modules.push((raw_names::of_token(&text[word]).to_owned(), names.of(&line.to)));
        });
        modules
    }

    pub(super) fn program_item(&mut self, msg: &Value, world: &mut World<'_>, hierarchy: bool) -> Option<Value> {
        let asked = Asked::of(msg);
        let root = Path::new(&asked.file);
        let ws = world.mr.find_workspace_for_path(root)?;
        if ws.compiled_hash(&asked.file).is_some() || !self.programs(ws, world).contains(root) {
            return None;
        }
        let text = text_of(&asked, world);
        let word = raw_names::token_at(&text, byte_at(&text, asked.at?))?;
        let t = ridx_syntax::parse(&text);
        let prefix = qualifier(&t, word.start)?;
        let mut sources = self.modules_of(ws, world, root, &text).into_iter().filter(|(m, _)| m == prefix);
        let (_, file) = sources.next()?;
        if sources.next().is_some() {
            return None;
        }
        let uri = uri_of(&file, world.ov);
        let src = super::alternatives::now(&file, world);
        let tree = ridx_syntax::parse(&src);
        let pos = declaration(&tree, raw_names::of_token(&text[word]))?;
        let item = function_around(&tree, &uri, pos)?;
        if hierarchy {
            Some(json!([item]))
        } else {
            Some(json!({"uri":uri,"range":item["selectionRange"]}))
        }
    }

    pub(super) fn add_program_links(&mut self, msg: &Value, world: &mut World<'_>, result: &mut Value) {
        let asked = Asked::of(msg);
        let Some(ws) = world.mr.find_workspace_for_path(Path::new(&asked.file)) else {
            return;
        };
        let roots = self.programs(ws, world);
        if roots.is_empty() {
            return;
        }
        let Some(at) = asked.at else {
            return;
        };
        let src = text_of(&asked, world);
        let Some(word) = raw_names::token_at(&src, byte_at(&src, at)) else {
            return;
        };
        let name = raw_names::of_token(&src[word.clone()]);
        let Some(refs) = result.as_array_mut() else {
            return;
        };
        for root in roots {
            let Some(file) = root.to_str() else {
                continue;
            };
            let text = super::alternatives::now(file, world);
            if !text.contains(name) {
                continue;
            }
            let t = ridx_syntax::parse(&text);
            for (module, child) in self.modules_of(ws, world, &root, &text) {
                let child_src = super::alternatives::now(&child, world);
                let Some(start) = declaration(&ridx_syntax::parse(&child_src), name) else {
                    continue;
                };
                let child_uri = uri_of(&child, world.ov);
                let at_child = place_at(&child_src, start);
                let mentions = |r: &Value| r["uri"] == child_uri && span(&r["range"]).is_some_and(|(p, _)| p == at_child);
                let direct = asked.file == child && word.start == start;
                if !direct && !refs.iter().any(mentions) {
                    let Some(d) = ws.find_definition_at(&asked.file, at.0 + 1, world.conv.utf16_col_to_char_col(&asked.file, at.0 + 1, at.1)) else {
                        continue;
                    };
                    let col = child_src[..start].rsplit('\n').next().unwrap_or_default().chars().count() as u32 + 1;
                    if d.kind != ridx_format::DefKind::Fn || super::typed::file_of(&d) != child || (d.start_line, d.start_col) != (at_child.0 + 1, col) {
                        continue;
                    }
                }
                let uri = uri_of(file, world.ov);
                for w in raw_names::places(&text, name) {
                    if qualifier(&t, w.start) != Some(&module) {
                        continue;
                    }
                    let location = json!({"uri":uri,"range":range(place_at(&text,w.start),place_at(&text,w.end))});
                    if !refs.contains(&location) {
                        refs.push(location);
                    }
                }
            }
        }
    }
}
