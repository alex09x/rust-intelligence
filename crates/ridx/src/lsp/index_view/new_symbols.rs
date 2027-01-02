/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The items that new text declares, for a search for symbols. The index has those of the indexed texts.

use super::places::{place, place_at, range};
use super::uses::uri_of;
use super::without_index::name_of;
use super::{edited, Files, Handler, IndexView, World};
use crate::lsp::editing::declared_files::declared_in;
use crate::lsp::error::LspResult;
use crate::lsp::is_new_file;
use crate::lsp::navigation::declared::{header_of, kind_at, variants_of};
use crate::lsp::navigation::live_db_for;
use crate::lsp::position_converter::Moved;
use crate::lsp::protocol::uri_to_path;
use crate::lsp::symbols::{symbol_item, WORKSPACE_SYMBOL_LIMIT};
use ridx_format::navigation::{symbol_match, SymbolMatch};
use ridx_format::{raw_names, DefKind, WorkspaceIndex};
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// In how many files a part of a name is looked for. More are changed when another branch was checked out.
const FILES: usize = 16;

impl IndexView {
    /// The answer of `handler` to a search for symbols, with the items that new text declares.
    pub(super) fn symbols(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        let known = self.items(msg, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler)?;
        let query = msg["params"]["query"].as_str().unwrap_or_default();
        let mut new = Vec::new();
        for ws in world.mr.all_workspaces().filter(|_| !query.is_empty()) {
            let is_of_ws = |file: &str| world.mr.find_workspace_for_path(Path::new(file)).is_some_and(|of| std::ptr::eq(of, ws));
            let mut files: Files = edited(world.mr, world.ov).into_iter().filter(|(file, _)| is_of_ws(file)).collect();
            let changed = self.sources.changed(ws, world.conv);
            files.extend(changed.moved.iter().filter(|(file, _)| world.ov.get(file).is_none()).cloned());
            // Those that a line of an indexed text had named before they were there.
            let modules = self.left_out.new_files(ws, &mut self.sources);
            add_new_files(ws, (&changed.targets, modules), &mut files, &world);
            for (number, (file, moved)) in files.iter().enumerate() {
                new.extend(symbols_in(ws, (file, moved), query, number < FILES, &mut world));
            }
            // The others have no index, and nothing else tells of them.
            let Some(of) = self.text_crates(ws, &world) else { continue };
            let last = raw_names::shown(query).rsplit("::").next().unwrap_or_default().to_lowercase();
            for file in of.files().filter(|file| of.read(file).is_some_and(|read| read.can_have(&last))) {
                let Some(moved) = of.moved(file, files.get(file).map(|moved| &**moved)) else { continue };
                new.extend(symbols_in(ws, (file, &moved), query, true, &mut world));
            }
        }
        Ok(with_new(known, new, query, &world))
    }
}

/// An item of a text that is not indexed.
struct Symbol {
    /// As an answer has it.
    item: Value,
    how: SymbolMatch,
    is_type: bool,
    /// Whether it is on a line that the index has nothing of.
    is_new: bool,
}

/// `known`, what the index answers, with the items `new`: what is called as the query first, and all others when no type has a part of that.
fn with_new(known: Value, mut new: Vec<Symbol>, query: &str, world: &World<'_>) -> Value {
    let mut known = known.as_array().cloned().unwrap_or_default();
    let start = |item: &Value| Some((uri_to_path(item["location"]["uri"].as_str()?), place(&item["location"]["range"]["start"])?));
    // What the index has can be in something else now.
    let mut now: HashMap<_, _> = new.iter().filter_map(|symbol| Some((start(&symbol.item)?, symbol.item.clone()))).collect();
    let mut there = HashSet::new();
    for item in &mut known {
        there.extend(start(item));
        *item = start(item).and_then(|start| now.remove(&start)).filter(|now| now["name"] == item["name"]).unwrap_or_else(|| item.take());
    }
    // A file can be one with new text and one that is known by its text.
    new.retain(|symbol| symbol.is_new && start(&symbol.item).is_none_or(|start| there.insert(start)));
    if new.is_empty() {
        return known.into();
    }
    // Those of the libraries are for a name that nothing here has.
    let is_library = |item: &Value| start(item).is_some_and(|(file, _)| world.mr.all_workspaces().all(|ws| ws.is_external_path(Path::new(&file))));
    if known.iter().all(is_library) {
        known.clear();
    }
    let name = raw_names::shown(query);
    let is_exact = |item: &Value| name.contains("::") || item["name"] == *name;
    let is_type = |item: &Value| matches!(item["kind"].as_u64(), Some(4 | 10 | 11 | 23 | 26));
    let has_type = known.iter().any(|item| !is_exact(item) && is_type(item)) || new.iter().any(|symbol| symbol.is_type && symbol.how == SymbolMatch::Part);
    new.retain(|symbol| symbol.how == SymbolMatch::Exact || symbol.is_type || !has_type);
    known.retain(|item| is_exact(item) || is_type(item) || !has_type);
    new.sort_by_key(|symbol| (symbol.how, !symbol.is_type));
    let (exact, part): (Vec<Symbol>, Vec<Symbol>) = new.into_iter().partition(|symbol| symbol.how == SymbolMatch::Exact);
    let (first, last): (Vec<Value>, Vec<Value>) = known.into_iter().partition(is_exact);
    let new = |symbols: Vec<Symbol>| symbols.into_iter().map(|symbol| symbol.item);
    new(exact).chain(first).chain(new(part)).chain(last).take(WORKSPACE_SYMBOL_LIMIT).collect()
}

/// Adds the files that the index does not have: the roots of new targets, those of `modules`, and the ones that the texts of `files` name as modules.
fn add_new_files(ws: &WorkspaceIndex, (targets, modules): (&BTreeSet<PathBuf>, Vec<String>), files: &mut Files, world: &World<'_>) {
    for path in targets.iter().cloned().chain(modules.into_iter().map(PathBuf::from)) {
        let name = name_of(ws, world, &path);
        if !files.contains_key(&name) && world.ov.get(&name).is_none() {
            files.extend(std::fs::read_to_string(path).ok().map(|text| (name, Arc::new(Moved::unindexed(text)))));
        }
    }
    let mut left: Vec<String> = files.keys().cloned().collect();
    let roots = if left.is_empty() { Default::default() } else { live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).roots(ws) };
    while let Some(file) = left.pop() {
        let own = files.get(&file).map(|moved| moved.now.clone()).unwrap_or_default();
        let is_root = roots.contains(Path::new(&file)) || targets.contains(Path::new(&file));
        let text_of = |path: &Path| {
            if path == Path::new(&file) {
                Some(own.clone())
            } else {
                std::fs::read_to_string(path).ok().filter(|_| ws.source_hash_for_file(&path.to_string_lossy()).is_none())
            }
        };
        for path in declared_in(Path::new(&file), is_root, text_of).into_keys() {
            let name = name_of(ws, world, &path);
            if !files.contains_key(&name) && world.ov.get(&name).is_none() && ws.source_hash_for_file(&name).is_none() && is_new_file(ws, &name, world.ov) {
                files.extend(std::fs::read_to_string(&path).ok().map(|text| (name, Arc::new(Moved::unindexed(text)))));
            }
        }
    }
}

/// The items that `moved`, the file `file`, declares and that `query` finds. `with_parts`: also by a part of the name.
fn symbols_in(ws: &WorkspaceIndex, (file, moved): (&str, &Moved), query: &str, with_parts: bool, world: &mut World<'_>) -> Vec<Symbol> {
    let (text, asked) = (&moved.now, raw_names::shown(query));
    let last = asked.rsplit("::").next().unwrap_or_default();
    if !with_parts && raw_names::places(text, last).next().is_none() || moved.is_unindexed && moved.by_text.is_none() && !is_new_file(ws, file, world.ov) {
        return Vec::new();
    }
    let tree = ridx_syntax::parse(text);
    // No unit has one that is known by its text alone.
    let by_text = moved.by_text.as_ref().filter(|_| moved.is_unindexed);
    let mut module = by_text.and_then(|of| of.path_of_file(file));
    let mut found = Vec::new();
    let item = |node: NodeId| {
        let name = tree.range(node);
        kind_at(&tree, name.start).filter(|kind| !matches!(kind, DefKind::TyParam | DefKind::ConstParam)).map(|kind| (kind, name, node))
    };
    let items = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::Name).filter_map(item);
    let enums = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::Enum);
    let variants = enums.flat_map(|node| variants_of(&tree, node).map(move |name| (DefKind::Variant, name, node)).collect::<Vec<_>>());
    for (kind, name, node) in items.chain(variants) {
        let own = raw_names::of_token(&text[name.clone()]);
        // The path takes a map of the crate. `tasks::Run` finds `tasks::run`, and `Run` does not.
        let is_left_out = || live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).is_left_out_at(ws, file, name.start as u32, Some(world.ov));
        let how = symbol_match(last, "", own);
        if asked == last && (how.is_none() || how == Some(SymbolMatch::Part) && is_in_method(&tree, node)) {
            continue;
        }
        let module: &String = module.get_or_insert_with(|| live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).module_of(ws, file, Some(world.ov)).unwrap_or_default());
        let path = [&[module.as_str()], &*around(&tree, node, kind), &[own]].concat().join("::");
        let krate = module.split("::").next().unwrap_or_default();
        if let Some(how) = symbol_match(&asked, krate, &path).filter(|_| by_text.is_some() || !is_left_out()) {
            let is_type = matches!(kind, DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::Trait | DefKind::TyAlias | DefKind::AssocTy);
            let (start, end) = (place_at(text, name.start), place_at(text, name.end));
            let item = symbol_item((own, kind), (krate, &path), &uri_of(file, world.ov), range(start, end));
            found.push(Symbol { item, how, is_type, is_new: moved.is_new(start.0) });
        }
    }
    found
}

/// Whether `node`, the name of an item, is right in the body of a method. A search by a part of a name leaves out what is there.
fn is_in_method(tree: &SyntaxTree<'_>, node: NodeId) -> bool {
    let of = |node: NodeId| tree.parent(node).filter(|&list| tree.kind(list) == K::ItemList).and_then(|list| tree.parent(list)).map(|of| tree.kind(of));
    let around = tree.ancestors(node).skip(1).find(|&outer| matches!(tree.kind(outer), K::Fn | K::Module | K::Trait | K::Impl));
    tree.kind(node) == K::Name && around.is_some_and(|outer| tree.kind(outer) == K::Fn && matches!(of(outer), Some(K::Impl | K::Trait)))
}

/// The names of what is around the name `node` in its text: modules, functions, a trait, and the type of an `impl` that is declared beside it. For a
/// variant `node` is the enum.
fn around<'t>(tree: &SyntaxTree<'t>, node: NodeId, kind: DefKind) -> Vec<&'t str> {
    let name = |node: NodeId| tree.child(node, K::Name).map(|name| raw_names::of_token(tree.text(name)));
    let mut names: Vec<&str> = name(node).filter(|_| kind == DefKind::Variant).into_iter().collect();
    for outer in tree.ancestors(node).skip(usize::from(kind != DefKind::Variant)) {
        match tree.kind(outer) {
            K::Module | K::Fn | K::Trait => names.extend(name(outer)),
            K::Impl => {
                let ty = header_of(tree, outer).map(|(ty, _)| raw_names::of_token(&tree.src[ty]));
                let beside =
                    tree.parent(outer).into_iter().flat_map(|list| tree.children(list)).filter(|&item| matches!(tree.kind(item), K::Struct | K::Enum | K::Union | K::Trait));
                let beside: Vec<&str> = beside.filter_map(name).collect();
                names.extend(ty.filter(|ty| beside.contains(ty)));
            }
            _ => {}
        }
    }
    names.reverse();
    names
}
