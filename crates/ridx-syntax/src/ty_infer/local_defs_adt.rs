/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Local CST struct/union/enum-variant constructor shape, field lowering, and `Fn*` bound extraction
//! helpers for [`super::local_defs::LocalCstDefs`].

use super::db::{CtorShapeKind, TyDefDb, TyLangItem};
use super::local_defs::{effective_local_def_id, LocalCstDefs, LocalVariantNode};
use super::lower_ty::{effective_target_def, LowerTyEnv};
use super::tok_ty_scan::{for_each_top_comma, matching_delim, next_sig_idx, rfind_sig_idx, skip_leading_attrs_vis};
use super::ty::{InferTyId, InferTyKind};
use super::uf_table::InlineTyBuf;
use super::InferenceTable;
use crate::name_res::{CrateDefMap, CrateId, FileId, FileNameRes, GlobalDefId, ItemDb, ItemKind};
use crate::sema_fn::norm_ident;
use crate::syntax_kind::SyntaxKind as K;
use crate::token::{Token, TokenKind as T};
use crate::tree::{NodeId, SyntaxTree};

pub(super) fn detect_struct_shape(st: &SyntaxTree<'_>, node: NodeId) -> CtorShapeKind {
    let Some(tt) = st.child(node, K::TokenTree) else {
        return CtorShapeKind::Unit;
    };
    let toks = st.tokens_of(tt);
    match next_sig_idx(toks, 0).map(|i| toks[i].kind) {
        Some(T::LParen) => CtorShapeKind::Tuple,
        Some(T::LBrace) => CtorShapeKind::Record,
        _ => CtorShapeKind::Unit,
    }
}

impl LocalCstDefs {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn index_enum_variants(&mut self, st: &SyntaxTree<'_>, enode: NodeId, edef: GlobalDefId, gc: u16, dm: Option<&CrateDefMap>, idb: Option<&dyn ItemDb>, file: FileId) {
        let Some(tt) = st.child(enode, K::TokenTree) else {
            return;
        };
        let toks = st.tokens_of(tt);
        let (Some(open), Some(close)) = (next_sig_idx(toks, 0), rfind_sig_idx(toks)) else {
            return;
        };
        if toks[open].kind != T::LBrace || open >= close {
            return;
        }
        let base_off = st.node(tt).first as usize;
        for_each_top_comma(&toks[open + 1..close], |clause| {
            let Some(ni) = skip_leading_attrs_vis(clause, 0) else {
                return;
            };
            let ntok = clause[ni];
            if !matches!(ntok.kind, T::Ident | T::RawIdent) {
                return;
            }
            let mut shape = CtorShapeKind::Unit;
            let mut body_range = (0u32, 0u32);
            if let Some(pi) = next_sig_idx(clause, ni + 1) {
                if matches!(clause[pi].kind, T::LParen | T::LBrace) {
                    if let Some(end_p) = matching_delim(clause, pi) {
                        shape = if clause[pi].kind == T::LParen { CtorShapeKind::Tuple } else { CtorShapeKind::Record };
                        let sub_base = (clause.as_ptr() as usize - toks.as_ptr() as usize) / core::mem::size_of::<Token>();
                        body_range = ((base_off + sub_base + pi + 1) as u32, (base_off + sub_base + end_p) as u32);
                    }
                }
            }
            let (vns, vne) = if st.src.get(ntok.start as usize..ntok.start as usize + 2) == Some("r#") { (ntok.start + 2, ntok.end) } else { (ntok.start, ntok.end) };
            let vdef = dm
                .and_then(|dm| {
                    idb.map(|idb| idb.def_at_byte_span(dm.krate, file, vns, vne)).filter(|d| d.is_some()).or_else(|| {
                        let variant = dm.item_at(idb, file, ntok.start, ntok.end).filter(|i| i.kind == ItemKind::Variant)?;
                        Some(effective_local_def_id(variant.index_def, variant.id))
                    })
                })
                .unwrap_or_else(|| GlobalDefId::new(CrateId::LOCAL_OVERLAY, 0xA000_0000 | ntok.start));
            self.variants.push(LocalVariantNode { def: vdef, enum_def: edef, enum_node: enode, enum_generics: gc, shape, tok_start: body_range.0, tok_end: body_range.1 });
        });
    }

    pub fn def_ty(&self, def: GlobalDefId, st: &SyntaxTree<'_>, file_res: &FileNameRes, db: &dyn TyDefDb, table: &mut InferenceTable) -> Option<(u16, CtorShapeKind, InferTyId)> {
        if let Some(v) = self.variants.iter().find(|v| v.def == def) {
            let mut params = InlineTyBuf::new();
            for idx in 0..v.enum_generics {
                params.push(table.arena.mk_param(idx, GlobalDefId::NONE));
            }
            return Some((v.enum_generics, v.shape, table.arena.mk_adt(v.enum_def, params.as_slice())));
        }
        let item = self.find_item_by_def(def)?;
        match item.kind {
            ItemKind::Struct | ItemKind::Enum | ItemKind::Union => {
                let mut params = InlineTyBuf::new();
                for idx in 0..item.generic_count {
                    params.push(table.arena.mk_param(idx, GlobalDefId::NONE));
                }
                Some((item.generic_count, item.shape, table.arena.mk_adt(item.def, params.as_slice())))
            }
            ItemKind::Const | ItemKind::Static => {
                let ty = self.const_or_static_ty(def, st, file_res, db, table)?;
                Some((0, CtorShapeKind::None, ty))
            }
            ItemKind::TypeAlias => {
                let (gc, ty) = self.lower_type_alias(def, st, file_res, db, table, 0)?;
                Some((gc, CtorShapeKind::None, ty))
            }
            _ => None,
        }
    }

    pub fn lower_type_alias(
        &self,
        def: GlobalDefId,
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
        depth: u8,
    ) -> Option<(u16, InferTyId)> {
        if depth > 16 {
            return None;
        }
        let item = self.find_item_by_def(def).filter(|i| i.kind == ItemKind::TypeAlias)?;
        let ty_node = st.children(item.node).find(|&c| st.kind(c).is_type())?;
        let env = LowerTyEnv { st, file_res, db, local_defs: self, self_ty: None, impl_owner: None, impl_generics: 0, item_owner: Some(item.node), in_body: false, sub_map: None };
        Some((item.generic_count, env.lower_cst_ty_rec(table, ty_node, depth + 1)))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn generic_param_default_ty(
        &self,
        def: GlobalDefId,
        param_idx: u16,
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
        depth: u8,
    ) -> Option<InferTyId> {
        if depth > 16 {
            return None;
        }
        let owner_def = self.variants.iter().find(|v| v.def == def).map_or(def, |v| v.enum_def);
        let item = self.find_item_by_def(owner_def)?;
        let gpl = st.child(item.node, K::GenericParamList)?;
        let tp = st.children(gpl).filter(|&c| matches!(st.kind(c), K::TypeParam | K::ConstParam)).nth(param_idx as usize)?;
        if !st.own_tokens(tp).any(|(_, t)| t.kind == T::Eq) {
            return None;
        }
        if st.kind(tp) == K::ConstParam {
            return Some(table.arena.mk_array(InferTyId::NEVER, u64::MAX));
        }
        let ty_node = st.children(tp).find(|&c| st.kind(c).is_type())?;
        let env = LowerTyEnv { st, file_res, db, local_defs: self, self_ty: None, impl_owner: None, impl_generics: 0, item_owner: Some(item.node), in_body: false, sub_map: None };
        Some(env.lower_cst_ty_rec(table, ty_node, depth + 1))
    }

    /// The default of the parameter `index` of a trait of the text. `Self` is the parameter in front of the first.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn default_in_trait(
        &self,
        def: GlobalDefId,
        index: u16,
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
        depth: u8,
    ) -> Option<InferTyId> {
        let owner = self.traits.iter().find(|t| t.def == def)?.node;
        let mut params = st.children(st.child(owner, K::GenericParamList)?).filter(|&c| matches!(st.kind(c), K::TypeParam | K::ConstParam));
        let param = params.nth(index as usize).filter(|&param| st.own_tokens(param).any(|(_, t)| t.kind == T::Eq))?;
        if st.kind(param) == K::ConstParam {
            return Some(table.arena.mk_array(InferTyId::NEVER, u64::MAX));
        }
        let value = st.children(param).find(|&c| st.kind(c).is_type())?;
        let self_ty = Some(table.arena.mk_param(0, GlobalDefId::NONE));
        let env = LowerTyEnv { st, file_res, db, local_defs: self, self_ty, impl_owner: Some(owner), impl_generics: 0, item_owner: None, in_body: false, sub_map: None };
        Some(env.lower_cst_ty_rec(table, value, depth))
    }

    pub fn const_or_static_ty(&self, def: GlobalDefId, st: &SyntaxTree<'_>, file_res: &FileNameRes, db: &dyn TyDefDb, table: &mut InferenceTable) -> Option<InferTyId> {
        let item = self.find_item_by_def(def).filter(|i| matches!(i.kind, ItemKind::Const | ItemKind::Static))?;
        let self_ty = item.impl_node.map(|im| self.lower_impl_self_ty(im, st, file_res, db, table).1);
        let ty_node = st.children(item.node).find(|&c| st.kind(c).is_type())?;
        let env =
            LowerTyEnv { st, file_res, db, local_defs: self, self_ty, impl_owner: item.impl_node, impl_generics: 0, item_owner: Some(item.node), in_body: false, sub_map: None };
        Some(env.lower_cst_ty(table, ty_node))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn param_fn_bound(
        &self,
        owner_def: GlobalDefId,
        param_idx: u16,
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
        inputs_out: &mut Vec<InferTyId>,
    ) -> Option<(TyLangItem, InferTyId)> {
        let item = self.find_item_by_def(owner_def)?;
        let (impl_gc, self_ty) = self.owner_generics_and_self_ty(item.impl_node, st, file_res, db, table);
        let env = LowerTyEnv {
            st,
            file_res,
            db,
            local_defs: self,
            self_ty,
            impl_owner: item.impl_node,
            impl_generics: impl_gc,
            item_owner: Some(item.node),
            in_body: false,
            sub_map: None,
        };
        extract_cst_fn_bound(st, file_res, db, item.node, impl_gc, param_idx, &env, table, inputs_out)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn extract_cst_fn_bound(
    st: &SyntaxTree<'_>,
    file_res: &FileNameRes,
    db: &dyn TyDefDb,
    fn_node: NodeId,
    impl_gc: u16,
    param_idx: u16,
    env: &LowerTyEnv<'_, '_>,
    table: &mut InferenceTable,
    inputs_out: &mut Vec<InferTyId>,
) -> Option<(TyLangItem, InferTyId)> {
    let owner = env.impl_owner;
    let (of, index) = match param_idx.checked_sub(impl_gc) {
        Some(index) => (fn_node, index),
        // The first one of a trait is `Self`.
        None => (owner?, param_idx.checked_sub(owner.is_some_and(|owner| st.kind(owner) == K::Trait).into())?),
    };
    let param = st.children(st.child(of, K::GenericParamList)?).filter(|&c| matches!(st.kind(c), K::TypeParam | K::ConstParam)).nth(index as usize)?;
    let name = norm_ident(st.text(st.child(param, K::Name)?));
    if let Some(found) = st.child(param, K::TypeBoundList).and_then(|list| scan_bound_list_for_fn(st, file_res, db, list, env, table, inputs_out)) {
        return Some(found);
    }
    for clause in [Some(fn_node), owner].into_iter().flatten().filter_map(|item| st.child(item, K::WhereClause)) {
        for pred in st.children(clause).filter(|&c| st.kind(c) == K::WherePred) {
            let is_of_param = st.children(pred).find(|&c| st.kind(c).is_type()).is_some_and(|lhs| norm_ident(st.text(lhs).trim()) == name);
            let list = st.child(pred, K::TypeBoundList).filter(|_| is_of_param);
            if let Some(found) = list.and_then(|list| scan_bound_list_for_fn(st, file_res, db, list, env, table, inputs_out)) {
                return Some(found);
            }
        }
    }
    None
}

fn scan_bound_list_for_fn(
    st: &SyntaxTree<'_>,
    file_res: &FileNameRes,
    db: &dyn TyDefDb,
    tbl: NodeId,
    env: &LowerTyEnv<'_, '_>,
    table: &mut InferenceTable,
    inputs_out: &mut Vec<InferTyId>,
) -> Option<(TyLangItem, InferTyId)> {
    for tb in st.children(tbl).filter(|&c| st.kind(c) == K::TypeBound) {
        let Some(p) = st.child(tb, K::Path) else {
            continue;
        };
        let Some(rref) = file_res.path_tail_ref(p) else {
            continue;
        };
        let tdef = effective_target_def(rref.target);
        let li = db.lang_item_of_def(tdef).or_else(|| {
            let tail = st.children(p).filter(|&c| st.kind(c) == K::PathSegment).last()?;
            let (_, tok) = st.own_tokens(tail).find(|(_, t)| matches!(t.kind, T::Ident | T::RawIdent))?;
            match norm_ident(tok.text(st.src)) {
                "Fn" => Some(TyLangItem::Fn),
                "FnMut" => Some(TyLangItem::FnMut),
                "FnOnce" => Some(TyLangItem::FnOnce),
                "AsyncFn" => Some(TyLangItem::AsyncFn),
                "AsyncFnMut" => Some(TyLangItem::AsyncFnMut),
                "AsyncFnOnce" => Some(TyLangItem::AsyncFnOnce),
                _ => None,
            }
        })?;
        if !li.is_fn_trait() {
            continue;
        }
        let tail = st.children(p).filter(|&c| st.kind(c) == K::PathSegment).last()?;
        let mut args = InlineTyBuf::new();
        env.collect_segment_args(table, tail, &mut args, 0);
        env.named_types(table, tail, 0).into_iter().for_each(|(_, ty)| args.push(ty));
        if args.as_slice().len() >= 2 {
            let tup = args.as_slice()[0];
            let ret = args.as_slice()[1];
            inputs_out.clear();
            if let InferTyKind::Tuple(r) = table.arena.kind(tup) {
                inputs_out.extend_from_slice(table.arena.slice(r));
            }
            return Some((li, ret));
        }
    }
    None
}
