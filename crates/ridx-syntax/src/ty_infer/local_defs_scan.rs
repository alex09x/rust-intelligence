/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Reads the items of a text for [`LocalCstDefs`]. Those that the index knows are left to it, but for the one that is asked about.

use super::db::CtorShapeKind;
use super::local_defs::{def_sort_key, effective_local_def_id, LocalCstDefs, LocalImplNode, LocalItemNode, LocalTraitNode};
use super::local_defs_macros::count_cst_generics;
use crate::name_res::def_collect_index::start_behind_attributes;
use crate::name_res::{eval_outer_attrs, CrateDefMap, CrateId, FileId, GlobalDefId, ItemDb, ItemKind};
use crate::syntax_kind::SyntaxKind as K;
use crate::token::TokenKind as T;
use crate::tree::{NodeId, SyntaxTree};

/// Which items of a container the index knows as they are in the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Known {
    All,
    /// Those that were kept since: the file has others, too.
    Kept,
    None,
}

impl Known {
    pub fn of_file(def_map: Option<&CrateDefMap>, item_db: Option<&dyn ItemDb>, file: FileId) -> Self {
        match (item_db, def_map) {
            (Some(db), Some(dm)) if db.crate_root_def(dm.krate).is_some() => {
                if dm.is_dirty_file(file) {
                    Known::Kept
                } else {
                    Known::All
                }
            }
            _ => Known::None,
        }
    }

    fn is_known(self, st: &SyntaxTree<'_>, item: NodeId, def_map: Option<&CrateDefMap>, item_db: Option<&dyn ItemDb>, file: FileId) -> bool {
        let is_kept = |(db, dm): (&dyn ItemDb, &CrateDefMap)| {
            let start = start_behind_attributes(st, item);
            db.is_kept(dm.krate, file, start, start + 1)
        };
        match self {
            Known::All => true,
            Known::Kept => st.kind(item) != K::Module && item_db.zip(def_map).is_some_and(is_kept),
            Known::None => false,
        }
    }
}

impl LocalCstDefs {
    /// Reads the items of `st` that the index does not know as they are there, but not those in the bodies of functions.
    pub(super) fn index_declarations(&mut self, st: &SyntaxTree<'_>, map: &CrateDefMap, item_db: &dyn ItemDb, file: FileId) {
        self.clear();
        self.file_krate = map.krate;
        let known = Known::of_file(Some(map), Some(item_db), file);
        self.scan_container(st, st.root(), None, Some(map), Some(item_db), file, known, Some((u32::MAX, u32::MAX)));
        self.finish_scan();
    }

    /// Sorts what [`Self::scan_container`] found.
    pub(super) fn finish_scan(&mut self) {
        for (idx, it) in self.items.iter().enumerate() {
            let i32_idx = idx as u32;
            self.by_def.push((def_sort_key(it.def), i32_idx));
            self.by_node.push((it.node.0, i32_idx));
        }
        self.by_def.sort_unstable_by_key(|&(k, _)| k);
        self.by_node.sort_unstable_by_key(|&(n, _)| n);
        self.finalize_macro_tables();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn scan_container(
        &mut self,
        st: &SyntaxTree<'_>,
        container: NodeId,
        impl_node: Option<NodeId>,
        def_map: Option<&CrateDefMap>,
        item_db: Option<&dyn ItemDb>,
        file: FileId,
        known: Known,
        target: Option<(u32, u32)>,
    ) {
        for ch in st.children(container) {
            if item_db.zip(def_map).is_some_and(|(db, map)| is_left_out(st, ch, db, map.krate)) {
                continue;
            }
            let is_known = known.is_known(st, ch, def_map, item_db, file);
            let skip_type_items = is_known && (known == Known::Kept || def_map.is_some_and(|dm| dm.indexed_clean));
            let overlaps = target.is_none_or(|(ts, te)| ch.0 < te && ts < st.node(ch).subtree_end);
            if is_known
                && !overlaps
                && (matches!(st.kind(ch), K::Fn | K::Const | K::Static | K::Impl | K::Module | K::ExternBlock)
                    || (skip_type_items && matches!(st.kind(ch), K::Struct | K::Union | K::Enum | K::Trait | K::TypeAlias)))
            {
                continue;
            }
            if let (K::Struct | K::Union | K::Enum, Some((db, dm))) = (st.kind(ch), item_db.zip(def_map)) {
                self.find_left_out(st, ch, db, dm.krate);
            }
            match st.kind(ch) {
                K::Module | K::ExternBlock => {
                    if let Some(il) = st.child(ch, K::ItemList) {
                        self.scan_container(st, il, None, def_map, item_db, file, known, target);
                    }
                }
                K::Impl => {
                    let has_for = st.own_tokens(ch).any(|(_, t)| t.kind == T::For);
                    let is_negative = has_for && st.own_tokens(ch).any(|(_, t)| t.kind == T::Bang);
                    let trait_path = if has_for { st.children(ch).find(|&c| st.kind(c).is_type()).and_then(|tn| st.child(tn, K::Path)) } else { None };
                    self.impls.push(LocalImplNode { node: ch, impl_generics: count_cst_generics(st, ch), has_for, is_negative, trait_path, indexed_in_clean_db: is_known });
                    if let Some(il) = st.child(ch, K::ItemList) {
                        self.scan_container(st, il, Some(ch), def_map, item_db, file, if is_known { Known::All } else { Known::None }, target);
                    }
                }
                K::Trait => {
                    let def = resolve_item_node_def(st, ch, false, def_map, item_db, file);
                    if def.is_some() {
                        self.traits.push(LocalTraitNode { def, node: ch, trait_generics: count_cst_generics(st, ch), is_read: overlaps || !is_known });
                    }
                    if overlaps || !is_known {
                        if let Some(il) = st.child(ch, K::ItemList) {
                            self.scan_container(st, il, Some(ch), def_map, item_db, file, if is_known { Known::All } else { Known::None }, target);
                        }
                    }
                }
                K::Fn => {
                    let def = resolve_item_node_def(st, ch, impl_node.is_some(), def_map, item_db, file);
                    if def.is_some() {
                        let parent_gc = impl_node.map_or(0, |im| if st.kind(im) == K::Trait { 1 + count_cst_generics(st, im) } else { count_cst_generics(st, im) });
                        let gc = parent_gc + count_cst_generics(st, ch);
                        let kind = if impl_node.is_some() { ItemKind::AssocFn } else { ItemKind::Fn };
                        self.items.push(LocalItemNode { def, node: ch, impl_node, kind, generic_count: gc, shape: CtorShapeKind::None, is_indexed: is_known });
                    }
                    if overlaps {
                        if let Some(body) = st.child(ch, K::BlockExpr).filter(|&b| target.is_none_or(|(ts, te)| b.0 < te && ts < st.node(b).subtree_end)) {
                            self.scan_block_items(st, body, def_map, item_db, file, 0);
                            self.scan_body_macros(st, body, def_map, item_db, file);
                        }
                    }
                }
                K::Struct | K::Union => {
                    let def = resolve_item_node_def(st, ch, false, def_map, item_db, file);
                    if def.is_some() {
                        let gc = count_cst_generics(st, ch);
                        let kind = if st.kind(ch) == K::Struct { ItemKind::Struct } else { ItemKind::Union };
                        let shape = super::local_defs_adt::detect_struct_shape(st, ch);
                        self.items.push(LocalItemNode { def, node: ch, impl_node: None, kind, generic_count: gc, shape, is_indexed: is_known });
                    }
                }
                K::Enum => {
                    let def = resolve_item_node_def(st, ch, false, def_map, item_db, file);
                    if def.is_some() {
                        let gc = count_cst_generics(st, ch);
                        self.items.push(LocalItemNode {
                            def,
                            node: ch,
                            impl_node: None,
                            kind: ItemKind::Enum,
                            generic_count: gc,
                            shape: CtorShapeKind::None,
                            is_indexed: is_known,
                        });
                        self.index_enum_variants(st, ch, def, gc, def_map, item_db, file);
                    }
                }
                K::TypeAlias => {
                    let def = resolve_item_node_def(st, ch, impl_node.is_some(), def_map, item_db, file);
                    if def.is_some() {
                        let gc = count_cst_generics(st, ch);
                        self.items.push(LocalItemNode { def, node: ch, impl_node, kind: ItemKind::TypeAlias, generic_count: gc, shape: CtorShapeKind::None, is_indexed: is_known });
                    }
                }
                K::Const | K::Static => {
                    let def = resolve_item_node_def(st, ch, impl_node.is_some(), def_map, item_db, file);
                    if def.is_some() {
                        let kind = if st.kind(ch) == K::Static { ItemKind::Static } else { ItemKind::Const };
                        self.items.push(LocalItemNode { def, node: ch, impl_node, kind, generic_count: 0, shape: CtorShapeKind::None, is_indexed: is_known });
                    }
                    if overlaps {
                        self.scan_body_macros(st, ch, def_map, item_db, file);
                    }
                }
                _ => {}
            }
        }
    }

    fn scan_block_items(&mut self, st: &SyntaxTree<'_>, block: NodeId, def_map: Option<&CrateDefMap>, item_db: Option<&dyn ItemDb>, file: FileId, depth: u16) {
        if depth > 96 || !st.nodes[block.0 as usize + 1..st.node(block).subtree_end as usize].iter().any(|n| n.kind.is_item()) {
            return;
        }
        self.scan_container(st, block, None, def_map, item_db, file, Known::None, None);
        for ch in st.children(block) {
            if !st.kind(ch).is_item() {
                self.scan_block_items(st, ch, def_map, item_db, file, depth + 1);
            }
        }
    }
}

/// Whether the configuration of `krate` leaves `item` out.
fn is_left_out(st: &SyntaxTree<'_>, item: NodeId, db: &dyn ItemDb, krate: CrateId) -> bool {
    st.children(item).next().is_some_and(|first| st.kind(first) == K::Attr) && !eval_outer_attrs(st, item, db, krate).enabled
}

fn resolve_item_node_def(st: &SyntaxTree<'_>, node: NodeId, is_assoc: bool, def_map: Option<&CrateDefMap>, item_db: Option<&dyn ItemDb>, file: FileId) -> GlobalDefId {
    let Some(nn) = st.child(node, K::Name) else { return GlobalDefId::NONE };
    let r = st.range(nn);
    let (s, e) = (r.start as u32, r.end as u32);
    if let Some(dm) = def_map {
        if let Some(d) = item_db.map(|idb| idb.def_at_byte_span(dm.krate, file, s, e)).filter(|d| d.is_some()) {
            return d;
        }
        if is_assoc {
            if let Some(ai) = dm.member_at(item_db, file, s, e).filter(|a| a.def.is_some()) {
                return ai.def;
            }
        }
        if let Some(it) = dm.item_at(item_db, file, s, e) {
            return effective_local_def_id(it.index_def, it.id);
        }
    }
    GlobalDefId::new(CrateId::LOCAL_OVERLAY, 0x9000_0000 | node.0)
}
