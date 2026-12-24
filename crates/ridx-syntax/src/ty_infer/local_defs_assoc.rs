/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The associated items of the traits and `impl`s of a text: which one a name stands for, and what is written about it.

use super::autoderef::impl_target_key_of_ty;
use super::db::TyDefDb;
use super::local_defs::LocalCstDefs;
use super::local_defs_impl::find_assoc_fn;
use super::lower_ty::effective_target_def;
use super::ty::{InferTyId, InferTyKind};
use super::uf_table::InlineTyBuf;
use super::{InferTyArena, InferenceTable};
use crate::name_res::{FileNameRes, GlobalDefId, ImplTargetKey, ItemKind};
use crate::sema_fn::norm_ident;
use crate::syntax_kind::SyntaxKind as K;
use crate::tree::{NodeId, SyntaxTree};

impl LocalCstDefs {
    pub(super) fn resolve_local_trait_assoc_def(&self, trait_def: GlobalDefId, raw_assoc_def: GlobalDefId, assoc_name: &str, st: &SyntaxTree<'_>) -> GlobalDefId {
        if !assoc_name.is_empty() && trait_def.is_some() {
            if let Some(tr) = self.traits.iter().find(|t| t.def == trait_def) {
                if let Some(it) = self
                    .items
                    .iter()
                    .find(|i| i.impl_node == Some(tr.node) && i.kind == ItemKind::TypeAlias && st.child(i.node, K::Name).is_some_and(|n| norm_ident(st.text(n)) == assoc_name))
                {
                    return it.def;
                }
            }
        }
        raw_assoc_def
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_assoc_trait_and_args(
        &self,
        qtrait_def: GlobalDefId,
        assoc_def: GlobalDefId,
        assoc_name: &str,
        sty: InferTyId,
        self_ty: Option<InferTyId>,
        impl_owner: Option<NodeId>,
        explicit_args: &[InferTyId],
        st: &SyntaxTree<'_>,
        table: &mut InferenceTable,
    ) -> (GlobalDefId, GlobalDefId, InlineTyBuf) {
        let mut args = InlineTyBuf::new();
        for &a in explicit_args {
            args.push(a);
        }
        let mut tdef = qtrait_def;
        if !tdef.is_some() {
            // `Self::Item` of `trait Longer: Iterator` is the one of `Iterator`.
            let declares = |owner| assoc_name.is_empty() || assoc_ty_in(st, owner, assoc_name).is_some();
            if let Some(owner) = impl_owner.filter(|&o| st.kind(o) == K::Trait && declares(o)) {
                if self_ty == Some(sty) {
                    if let Some(tr) = self.traits.iter().find(|t| t.node == owner) {
                        tdef = tr.def;
                        if args.as_slice().is_empty() {
                            for i in 0..tr.trait_generics {
                                args.push(table.arena.mk_param(1 + i, GlobalDefId::NONE));
                            }
                        }
                    }
                }
            }
            if !tdef.is_some() && self.traits.iter().any(|t| t.def == assoc_def) {
                tdef = assoc_def;
            }
            if !tdef.is_some() {
                if let Some(tr_node) = self.find_item_by_def(assoc_def).and_then(|i| i.impl_node) {
                    if let Some(tr) = self.traits.iter().find(|t| t.node == tr_node) {
                        tdef = tr.def;
                    }
                }
            }
        }
        let canon_assoc = self.resolve_local_trait_assoc_def(tdef, assoc_def, assoc_name, st);
        (tdef, canon_assoc, args)
    }

    /// How many types and constants the trait `of` of the text is generic over.
    pub fn trait_params(&self, of: GlobalDefId) -> Option<u16> {
        self.traits.iter().find(|item| item.def == of).map(|item| item.trait_generics)
    }

    /// The names of the associated types that the trait `of` of the text has itself, in their order.
    pub fn assoc_types<'s>(&self, of: GlobalDefId, st: &SyntaxTree<'s>) -> Option<Vec<&'s str>> {
        let declared = self.traits.iter().find(|item| item.def == of)?;
        let members = st.children(st.child(declared.node, K::ItemList)?);
        Some(members.filter(|&item| st.kind(item) == K::TypeAlias).filter_map(|item| Some(norm_ident(st.text(st.child(item, K::Name)?)))).collect())
    }

    /// The associated type `name` of `impl Has<Made = u8>`, or of `dyn Has<Made = u8>`: what is written for it. The type has what is
    /// written after the arguments of the trait, without the names.
    pub(super) fn assoc_ty_of_bound(&self, of: GlobalDefId, name: &str, ty: InferTyId, st: &SyntaxTree<'_>, table: &InferenceTable) -> Option<InferTyId> {
        let (InferTyKind::Opaque { def, args } | InferTyKind::Dyn { principal: def, args }) = table.arena.kind(ty) else { return None };
        let declared = self.traits.iter().find(|item| item.def == of && def == of)?;
        let types = self.assoc_types(of, st)?;
        let at = types.iter().position(|&declared| declared == name)?;
        let written = table.arena.slice(args).get(declared.trait_generics as usize..)?;
        // Which one is which is only clear when none was left out.
        written.get(at).copied().filter(|_| written.len() == types.len())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_ufcs_assoc_fn(
        &self,
        target: ImplTargetKey,
        trait_def: GlobalDefId,
        fn_name: &str,
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
    ) -> GlobalDefId {
        if trait_def.is_some() {
            if let Some(tr) = self.traits.iter().find(|t| t.def == trait_def) {
                if let Some(fn_node) = find_assoc_fn(st, tr.node, fn_name, false) {
                    return self.fn_def_for_node(fn_node);
                }
            }
            if let Some(meta) = db.trait_assoc_fn_by_name(trait_def, fn_name) {
                return meta.trait_fn_def;
            }
        }
        for imp in &self.impls {
            if imp.is_negative {
                continue;
            }
            let Some(fn_node) = find_assoc_fn(st, imp.node, fn_name, false) else {
                continue;
            };
            let (_, self_ty) = self.lower_impl_self_ty(imp.node, st, file_res, db, table);
            if impl_target_key_of_ty(&table.arena, self_ty) == target {
                return self.fn_def_for_node(fn_node);
            }
        }
        GlobalDefId::NONE
    }

    pub(super) fn assoc_ty_cst_bounds(&self, assoc_def: GlobalDefId, st: &SyntaxTree<'_>, file_res: &FileNameRes, out: &mut Vec<GlobalDefId>) {
        let Some(it) = self.find_item_by_def(assoc_def) else { return };
        for ch in st.children(it.node) {
            if st.kind(ch) == K::TypeBoundList {
                for tb in st.children(ch).filter(|&b| st.kind(b) == K::TypeBound) {
                    if let Some(p) = st.child(tb, K::Path).or_else(|| st.child(tb, K::PathType).and_then(|pt| st.child(pt, K::Path))) {
                        if let Some(r) = file_res.path_tail_ref_in_st(st, p) {
                            let td = effective_target_def(r.target);
                            if td.is_some() && !out.contains(&td) {
                                out.push(td);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Whether an `impl` for `ty` is one for all types that have its bounds: `impl<T: Has> More for T`, or for `&T`.
pub(super) fn is_for_any(arena: &InferTyArena, ty: InferTyId) -> bool {
    let ty = if let InferTyKind::Ref { inner, .. } = arena.kind(ty) { inner } else { ty };
    matches!(arena.kind(ty), InferTyKind::Param { .. })
}

/// The `type name` that the trait or `impl` `owner` has.
pub(super) fn assoc_ty_in(st: &SyntaxTree<'_>, owner: NodeId, name: &str) -> Option<NodeId> {
    let is_it = |&item: &NodeId| st.kind(item) == K::TypeAlias && st.child(item, K::Name).is_some_and(|n| norm_ident(st.text(n)) == name);
    st.children(st.child(owner, K::ItemList)?).find(is_it)
}
