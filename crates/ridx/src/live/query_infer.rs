/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The types in one function of a file, worked out when they are asked for and kept while the text of the file is the same.

use std::sync::Arc;

use ridx_format::WorkspaceIndex;
use ridx_syntax::name_res::{FileId, FileNameRes};
use ridx_syntax::ty_infer::{FnInferResult, FrozenTyArena, LocalCstDefs};
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree};

use super::query_cursor::smallest_type_node_at;
use super::query_state::{crate_now, LiveEngine};
use super::v5_db::RidxV5ItemDb;

const MAX_CACHED_FNS: usize = 256;

/// Which function was inferred, and from what. The types belong to nodes and places of this one text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FnKey {
    /// The unit that compiles the file here: another one may have other features.
    pub unit: usize,
    pub file: FileId,
    /// The hash of the text, or [`super::parsed::AS_INDEXED`].
    pub text: u64,
    /// The number of the map with the new items of the unit, 0 when it has none.
    pub items: u64,
    /// The function, or the constant, in the tree of the text.
    pub node: NodeId,
}

pub(crate) struct CachedFnInfer {
    pub fn_node: NodeId,
    pub file_res: Arc<FileNameRes>,
    pub local_defs: LocalCstDefs,
    pub result: FnInferResult,
    pub arena: FrozenTyArena,
}

/// The innermost function with a body around the byte `at`, or the constant or static whose value it is in. The names in the
/// signature of a function belong to it when the text is not the one of the index: that answers for them otherwise.
pub(super) fn enclosing_fn(st: &SyntaxTree<'_>, at: u32, is_indexed: bool) -> Option<NodeId> {
    let is_in = |node| (st.range(node).start..=st.range(node).end).contains(&(at as usize));
    let (mut cur, mut function, mut constant) = (st.root(), None, None);
    while let Some(child) = st.children(cur).find(|&c| is_in(c)) {
        match st.kind(child) {
            K::Fn if st.child(child, K::BlockExpr).is_some() => function = Some(child),
            K::Const | K::Static if constant.is_none() => constant = Some(child),
            _ => {}
        }
        cur = child;
    }
    let is_after_start = |node| at as usize >= st.range(node).start;
    let is_name_of_param = |function| st.child(function, K::ParamList).is_some_and(is_in) && smallest_type_node_at(st, at, None).is_none();
    let function = function.filter(|&f| !is_indexed || st.child(f, K::BlockExpr).is_none_or(is_after_start) || is_name_of_param(f));
    let value = |constant| st.children(constant).find(|&c| st.kind(c).is_expr() || st.kind(c) == K::MacroCall);
    function.or_else(|| constant.filter(|&c| value(c).is_some_and(is_after_start)))
}

impl LiveEngine {
    /// Works out the types in the function around the byte `at` of the file asked about, as the unit `r_idx` compiles it with
    /// the map number `items`. See [`enclosing_fn`].
    pub fn ensure_fn_inferred(&mut self, ws: &WorkspaceIndex, r_idx: usize, fid: FileId, items: u64, at: u32) -> Option<FnKey> {
        loop {
            let key = self.infer_fn_at(ws, r_idx, fid, items, at)?;
            if !self.read_asked(ws) {
                return Some(key);
            }
        }
    }

    fn infer_fn_at(&mut self, ws: &WorkspaceIndex, r_idx: usize, fid: FileId, items: u64, at: u32) -> Option<FnKey> {
        let parsed = Arc::clone(self.parsed.as_ref()?);
        let st = parsed.tree();
        let file = FnKey { unit: r_idx, file: fid, text: parsed.text_hash, items, node: st.root() };
        let key = FnKey { node: enclosing_fn(st, at, parsed.is_indexed())?, ..file };
        if self.fn_cache.contains_key(&key) {
            return Some(key);
        }
        let mut entry = self.entry_to_fill(key.node);
        let snap = self.snapshots.get(&r_idx)?;
        let now = crate_now(&self.snapshots, &self.dirty_crates, r_idx)?;
        let (_, mod_tree, dm) = now;
        let db = RidxV5ItemDb::view(ws, &self.src, &self.state).reading(&parsed).within(now);
        let has_signatures = ws.readers().get(r_idx).is_some_and(|r| !r.fn_sigs().is_empty());
        // Of items that the index does not know the types are read from the text, with the names in all of it.
        let needs_file = !has_signatures || dm.is_dirty_file(fid);
        if let Some((_, names)) = self.file_names.as_ref().filter(|(of, _)| needs_file && *of == file) {
            entry.file_res = Arc::clone(names);
        } else {
            let mut names = Arc::try_unwrap(std::mem::take(&mut entry.file_res)).unwrap_or_default();
            snap.put_ext_cache(std::mem::take(&mut self.shared_ext_cache));
            names.swap_scratch(&mut self.shared_file_res);
            if needs_file {
                snap.resolve_dirty_file_paths_into(&db, mod_tree, dm, fid, st, &mut names);
            } else {
                snap.resolve_dirty_fn_paths_into(&db, mod_tree, dm, fid, st, key.node, &mut names);
            }
            names.swap_scratch(&mut self.shared_file_res);
            self.shared_ext_cache = snap.take_ext_cache();
            entry.file_res = Arc::new(names);
            if needs_file {
                self.file_names = Some((file, Arc::clone(&entry.file_res)));
            }
        }
        // Expansions of macros and lookups that failed went through the items of the map.
        if self.macro_defs_items != items {
            (self.shared_macro_defs, self.macro_defs_items) = (LocalCstDefs::new(), items);
        }
        entry.local_defs.swap_macro_caches(&mut self.shared_macro_defs);
        if has_signatures {
            entry.local_defs.index_target_fn_with_item_db(st, Some(dm), Some(&db), fid, key.node);
        } else {
            entry.local_defs.index_file(st, Some(dm), fid);
        }
        entry.local_defs.swap_macro_caches(&mut self.shared_macro_defs);
        self.infer_ctx.infer_fn_into(st, &entry.file_res, &db, &entry.local_defs, key.node, &mut entry.result);
        entry.arena.copy_from(&self.infer_ctx.table.arena);
        self.fn_fifo.push_back(key);
        self.fn_cache.insert(key, entry);
        Some(key)
    }

    /// An entry for the function `fn_node`: the oldest one of a full cache, for its memory.
    fn entry_to_fill(&mut self, fn_node: NodeId) -> CachedFnInfer {
        if self.fn_cache.len() >= MAX_CACHED_FNS {
            if let Some(oldest) = self.fn_fifo.pop_front().and_then(|key| self.fn_cache.remove(&key)) {
                return CachedFnInfer { fn_node, ..oldest };
            }
        }
        let mut names = FileNameRes::new();
        names.refs.reserve(32);
        names.locals.reserve(8);
        let mut result = FnInferResult::new();
        result.expr_tys.reserve(32);
        result.pat_tys.reserve(8);
        result.local_tys.reserve(8);
        result.dot_refs.reserve(8);
        CachedFnInfer { fn_node, file_res: Arc::new(names), local_defs: LocalCstDefs::new(), result, arena: FrozenTyArena::with_capacity(64) }
    }

    /// Drops the functions whose text or tree is not there any more.
    pub(super) fn forget_fns(&mut self, is_gone: impl Fn(&FnKey) -> bool) {
        self.fn_cache.retain(|key, _| !is_gone(key));
        self.fn_fifo.retain(|key| !is_gone(key));
        self.file_names = self.file_names.take().filter(|(file, _)| !is_gone(file));
    }
}
