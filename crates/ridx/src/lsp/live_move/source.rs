/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Only ordinary file modules and explicit imports can establish a new binding here.
//! Never guess a destination by searching the workspace for the same short name.
use super::*;
use crate::lsp::intelligence::use_tree;
use crate::overlay::mapping::strip_trailing_whitespace_and_comments;
use crate::overlay::DocumentOverlay;
use ridx_syntax::{parse, sema_fn::norm_ident, SyntaxKind as K, TokenKind};

/// Every name of this view is without `r#`, as the files of the modules are: a crate of edition 2021 may write `gen` for
/// what one of 2024 has to call `r#gen`.
#[derive(Clone)]
pub(super) struct Item {
    pub name: String,
    pub kind: DefKind,
    pub start: usize,
    pub end: usize,
    pub position: (u32, u32),
    pub signature: String,
}

pub(super) struct Source {
    pub routes: Vec<routes::Import>,
    pub indexed: bool,
    pub changed_rules: BTreeMap<String, Option<String>>,
    pub api: surface::Surface,
    pub previous: Vec<surface::Decl>,
    pub krate: String,
    pub externs: BTreeSet<String>,
    pub doc: DocumentOverlay,
    pub items: Vec<Item>,
    pub removed: Vec<Item>,
    pub added: Vec<Item>,
    pub shifted: Vec<(Item, (u32, u32))>,
    pub modules: Vec<String>,
    pub imports: Vec<use_tree::Leaf>,
    /// The modules and imports of the file: a path that starts with such a name does not start at a crate.
    own_names: BTreeSet<String>,
    pub base: PathBuf,
    pub module: Vec<String>,
    pub root: PathBuf,
}

pub(super) fn declarations(text: &str) -> (Vec<Item>, Vec<String>) {
    declarations_in(text, &parse(text))
}

fn declarations_in(text: &str, tree: &ridx_syntax::SyntaxTree<'_>) -> (Vec<Item>, Vec<String>) {
    let mut lines = vec![0];
    lines.extend(text.match_indices('\n').map(|(at, _)| at + 1));
    let mut items = Vec::new();
    let mut modules = Vec::new();
    for node in tree.children(tree.root()) {
        let Some(name) = tree.child(node, K::Name) else { continue };
        let spelling = norm_ident(tree.text(name)).to_owned();
        if tree.children(node).any(|n| tree.kind(n) == K::Attr && ["cfg", "path"].iter().any(|attr| tree.text(n).contains(attr))) {
            continue;
        }
        let kind = match tree.kind(node) {
            K::Struct => DefKind::Struct,
            K::Enum => DefKind::Enum,
            K::Fn => DefKind::Fn,
            K::Module if tree.child(node, K::ItemList).is_none() => {
                modules.push(spelling);
                continue;
            }
            _ => continue,
        };
        let signature = tree.text(node).split('{').next().unwrap_or_default().trim().to_owned();
        let std::ops::Range { start, end } = tree.range(name);
        let line = lines.partition_point(|&at| at <= start);
        let position = (line as u32, text[lines[line - 1]..start].chars().count() as u32 + 1);
        items.push(Item { name: spelling, kind, start, end, position, signature });
    }
    (items, modules)
}

impl Source {
    pub fn read(file: &Path, root: &Path, ws: &WorkspaceIndex, ov: &OverlayManager, client: bool) -> Option<Self> {
        let path = file.to_str()?;
        let base = file.ancestors().find(|p| p.ends_with("src") && p.parent().is_some_and(|d| d.join("Cargo.toml").is_file()))?.to_owned();
        let mut module: Vec<_> = file.parent()?.strip_prefix(&base).ok()?.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        let stem = file.file_stem()?.to_str()?;
        if !(stem == "mod" || module.is_empty() && matches!(stem, "main" | "lib")) {
            module.push(stem.to_owned());
        }
        let open = ov.get(path);
        let hash = ws.source_hash_for_file(path);
        let text = if let Some(doc) = open {
            if (!client && hash == Some(doc.content_hash)) || doc.text.len() > 2_000_000 {
                return None;
            }
            doc.text.clone()
        } else {
            if std::fs::metadata(file).is_ok_and(|m| !m.is_file() || m.len() > 2_000_000) {
                return None;
            }
            match std::fs::read_to_string(file) {
                Ok(text) => text,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound && hash.is_some() => String::new(),
                _ => return None,
            }
        };
        let current_hash = ridx_format::normalized_source_hash(text.as_bytes());
        if text.len() > 2_000_000 || client != (hash == Some(current_hash)) {
            return None;
        }
        let old = match hash {
            _ if client => String::new(),
            Some(h) => open
                .and_then(|o| o.compiled_text.as_ref())
                .filter(|t| ridx_format::normalized_source_hash(t.as_bytes()) == h)
                .cloned()
                .or_else(|| crate::indexer::source_snapshots::compiled_source_snapshot(path, h))?,
            None => String::new(),
        };
        let old_tree = parse(&old);
        let (previous, _) = declarations_in(&old, &old_tree);
        let previous_surface = expansions::read(&old_tree, false, ws, path);
        drop(old_tree);
        let tree = parse(&text);
        let (items, modules) = declarations_in(&text, &tree);
        let api = expansions::read(&tree, true, ws, path);
        let routes = routes::imports(&tree);
        let mut own_names = surface::module_names(&tree);
        let mut changed_rules = BTreeMap::new();
        if !client {
            for name in previous_surface.exports.keys().chain(api.exports.keys()) {
                if previous_surface.exports.get(name) != api.exports.get(name) {
                    changed_rules.insert(name.clone(), api.exports.get(name).cloned());
                }
            }
        }
        drop(tree);
        let difference = |a: &[Item], b: &[Item]| {
            let present: BTreeSet<_> = b.iter().map(|i| (&i.name, i.kind as u8)).collect();
            a.iter().filter(|x| !present.contains(&(&x.name, x.kind as u8))).cloned().collect()
        };
        let old_positions: BTreeMap<_, _> = previous.iter().map(|i| (&i.signature, i.position)).collect();
        let shifted = items
            .iter()
            .filter_map(|item| {
                let &old = old_positions.get(&item.signature)?;
                (old != item.position).then(|| (item.clone(), old))
            })
            .collect();
        let removed = difference(&previous, &items);
        let added = difference(&items, &previous);
        let imports: Vec<_> = use_tree::level_uses(&text, (0, text.len())).into_iter().flat_map(|(_, s)| use_tree::bare_leaves(&s)).collect();
        own_names.extend(imports.iter().filter(|l| l.name.as_deref() != Some(l.path.trim_start_matches("::"))).filter_map(|l| l.name.clone()));
        let krate = crate_name(ws, file, &base).unwrap_or_default();
        let externs = ws.extern_crate_names_for_file(path).unwrap_or_default().into_iter().map(str::to_owned).collect();
        let mut doc = DocumentOverlay::parse_detached(text);
        doc.content_hash = current_hash;
        Some(Self {
            routes,
            indexed: hash.is_some(),
            api,
            previous: previous_surface.declarations,
            changed_rules,
            krate,
            externs,
            doc,
            items,
            removed,
            added,
            shifted,
            modules,
            imports,
            own_names,
            base,
            module,
            root: root.to_owned(),
        })
    }

    pub fn range(&self, start: usize, end: usize) -> Value {
        let (l, c) = self.doc.byte_offset_to_position(start);
        let (el, ec) = self.doc.byte_offset_to_position(end);
        json!({"start":{"line":l,"character":c},"end":{"line":el,"character":ec}})
    }

    pub fn offset(&self, msg: &Value) -> Option<usize> {
        let pos = &msg["params"]["position"];
        Some(self.doc.position_to_byte_offset(pos["line"].as_u64()? as u32, pos["character"].as_u64()? as u32))
    }

    pub fn binds(&self, prefix: &str, dest: &Source, krate: &str) -> bool {
        if self.base == dest.base {
            return self.local_module(prefix).is_some_and(|p| p == dest.module);
        }
        let mut parts = prefix.strip_prefix("::").unwrap_or(prefix).split("::").map(norm_ident);
        !krate.is_empty() && self.may_start_at_a_crate(prefix) && parts.next() == Some(krate) && parts.eq(dest.module.iter().map(String::as_str))
    }

    /// Whether the crate is meant by a name of a crate at the start of `path`: `::config` always is one, `config` only
    /// where the file has nothing else of this name.
    pub(super) fn may_start_at_a_crate(&self, path: &str) -> bool {
        !path.split("::").next().is_some_and(|first| self.own_names.contains(norm_ident(first)))
    }

    pub(super) fn local_module(&self, prefix: &str) -> Option<Vec<String>> {
        let mut parts = prefix.split("::").map(norm_ident);
        let mut path = match parts.next()? {
            "crate" => Vec::new(),
            "self" => self.module.clone(),
            "super" => {
                let mut m = self.module.clone();
                m.pop()?;
                m
            }
            _ => return None,
        };
        for s in parts {
            if s == "super" {
                path.pop()?;
            } else {
                if s.is_empty() || !s.chars().all(|c| c == '_' || c.is_alphanumeric()) {
                    return None;
                }
                path.push(s.to_owned())
            }
        }
        Some(path)
    }

    // Some clients report only the rewritten source. Follow its explicit imports,
    // never a directory walk or a glob, to locate a new file before its event arrives.
    pub fn destinations(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.imports
            .iter()
            .filter_map(|leaf| {
                let (prefix, name) = leaf.path.rsplit_once("::")?;
                if !self.removed.iter().any(|i| i.name == name) {
                    return None;
                }
                let module = self.local_module(prefix)?;
                if module.is_empty() {
                    return None;
                }
                let base = module.iter().fold(self.base.clone(), |dir, part| dir.join(part));
                Some([base.with_extension("rs"), base.join("mod.rs")])
            })
            .flatten()
    }

    pub fn imports_item(&self, dest: &Source, item: &Item, krate: &str) -> bool {
        let mut possible = self.imports.iter().filter(|l| l.name.as_deref() == Some(&item.name));
        let Some(leaf) = possible.next() else { return false };
        possible.next().is_none() && leaf.path.rsplit_once("::").is_some_and(|(p, n)| n == item.name && self.binds(p, dest, krate))
    }

    /// Index the changed files only. Skip name declarations, comments, field accesses,
    /// locally shadowed names, macro token trees and inline modules with their own scope.
    pub fn occurrences(&self, dest: &Source, item: &Item, krate: &str) -> Vec<Hit> {
        let text = &self.doc.text;
        if !text.contains(&item.name) {
            return vec![];
        }
        let same = std::ptr::eq(self, dest);
        let bare = same || self.imports_item(dest, item, krate) && !self.items.iter().any(|i| i.name == item.name);
        let tree = parse(text);
        let mut hits = vec![];
        for tok in &tree.tokens {
            if !matches!(tok.kind, TokenKind::Ident | TokenKind::RawIdent) || norm_ident(tok.text(text)) != item.name {
                continue;
            }
            let start = tok.start as usize;
            let end = tok.end as usize;
            let declaration = same && start == item.start;
            let node = tree.covering(start);
            let ancestors = || std::iter::once(node).chain(tree.ancestors(node));
            let mut implementation = false;
            if !declaration {
                if ancestors().any(|n| matches!(tree.kind(n), K::Attr | K::TokenTree | K::Module | K::IdentPat | K::TypeParam)) {
                    continue;
                }
                let import = ancestors().any(|n| tree.kind(n) == K::Use);
                let (line, col) = self.doc.byte_to_char_line_col(start);
                let before = strip_trailing_whitespace_and_comments(&text[..start]);
                if before.ends_with('.') || text[end..].starts_with('!') {
                    continue;
                }
                if import {
                    let Some(u) = ancestors().find(|&n| tree.kind(n) == K::Use) else { continue };
                    if tree.parent(u) != Some(tree.root()) || !self.imports_item(dest, item, krate) {
                        continue;
                    }
                } else if let Some(p) = self.doc.get_path_prefix_at(line, col) {
                    if !self.binds(&p, dest, krate) {
                        continue;
                    }
                } else {
                    if !bare || before.ends_with("::") || self.doc.find_definition_at(line, col).is_some_and(|d| d.kind == DefKind::Local) {
                        continue;
                    }
                    if ancestors().any(|n| tree.kind(n) == K::BlockExpr && tree.children(n).any(|c| matches!(tree.kind(c), K::Use | K::Struct | K::Fn | K::TypeAlias | K::Enum))) {
                        continue;
                    }
                    if !ancestors().any(|n| matches!(tree.kind(n), K::Path | K::PathType | K::PathExpr | K::PathSegment)) {
                        continue;
                    }
                    if ancestors().any(|n| {
                        tree.child(n, K::GenericParamList).is_some_and(|g| tree.children(g).any(|p| tree.child(p, K::Name).is_some_and(|k| norm_ident(tree.text(k)) == item.name)))
                    }) {
                        continue;
                    }
                }
                implementation =
                    ancestors().any(|n| tree.kind(n) == K::Impl && tree.children(n).filter(|&x| tree.kind(x).is_type()).last().is_some_and(|ty| tree.range(ty).start == start));
            }
            hits.push(Hit { start, end, declaration, implementation });
        }
        hits
    }
}
