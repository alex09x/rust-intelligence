/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The fields of structs, unions and variants as a text has them, without those that the configuration of the crate leaves out.

use super::db::{CtorShapeKind, TyDefDb};
use super::local_defs::LocalCstDefs;
use super::lower_ty::LowerTyEnv;
use super::tok_ty_scan::{for_each_top_comma, is_double_colon, matching_delim, next_sig_idx, rfind_sig_idx, skip_leading_attrs_vis};
use super::ty::InferTyId;
use super::InferenceTable;
use crate::name_res::attr::{eval_attr_bracket_tokens, EffectiveAttrs};
use crate::name_res::{CrateId, FileNameRes, GlobalDefId, ItemDb};
use crate::sema_fn::norm_ident;
use crate::syntax_kind::SyntaxKind as K;
use crate::token::{Token, TokenKind as T};
use crate::tree::{NodeId, SyntaxTree};

/// Whether `krate` is compiled with the field at the start of `tokens`, whose attributes are in front of it.
pub(super) fn is_configured(tokens: &[Token], src: &str, db: &dyn ItemDb, krate: CrateId) -> bool {
    let mut at = 0;
    while let Some(open) = next_sig_idx(tokens, at).filter(|&i| tokens[i].kind == T::Hash).and_then(|i| next_sig_idx(tokens, i + 1)) {
        let Some(close) = matching_delim(tokens, open) else { return true };
        let mut attribute = EffectiveAttrs::default();
        eval_attr_bracket_tokens(src, &tokens[open + 1..close], db, krate, &mut attribute);
        if !attribute.enabled {
            return false;
        }
        at = close + 1;
    }
    true
}

impl LocalCstDefs {
    /// Notes which fields of `item` the configuration of its crate leaves out, those of its variants too.
    pub(super) fn find_left_out(&mut self, st: &SyntaxTree<'_>, item: NodeId, db: &dyn ItemDb, krate: CrateId) {
        let Some(body) = st.child(item, K::TokenTree).map(|body| st.tokens_of(body)) else { return };
        let attributes = (0..body.len()).filter(|&at| body[at].kind == T::Hash);
        self.left_out.extend(attributes.filter(|&at| !is_configured(&body[at..], st.src, db, krate)).map(|at| body[at].start));
    }

    fn is_left_out(&self, field: &[Token]) -> bool {
        !self.left_out.is_empty() && next_sig_idx(field, 0).is_some_and(|first| self.left_out.contains(&field[first].start))
    }

    pub fn ctor_tuple_fields(
        &self,
        def: GlobalDefId,
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
        fields_out: &mut Vec<InferTyId>,
    ) -> Option<u16> {
        let (owner_node, gc, inner_toks) = self.body_tokens_of(st, def, CtorShapeKind::Tuple)?;
        let env = LowerTyEnv { st, file_res, db, local_defs: self, self_ty: None, impl_owner: None, impl_generics: 0, item_owner: Some(owner_node), in_body: false, sub_map: None };
        fields_out.clear();
        for_each_top_comma(inner_toks, |clause| {
            if let Some(ti) = skip_leading_attrs_vis(clause, 0).filter(|_| !self.is_left_out(clause)) {
                fields_out.push(env.lower_tok_slice_ty(table, &clause[ti..], 0));
            }
        });
        if let Some((_, _, tpl_ty)) = self.def_ty(def, st, file_res, db, table) {
            table.arena.record_overlay_fn_sig(def, fields_out, tpl_ty);
        }
        Some(gc)
    }

    pub fn field_ty(
        &self,
        owner_def: GlobalDefId,
        name: &str,
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
    ) -> Option<(u16, InferTyId)> {
        self.field_ty_and_def(owner_def, name, st, file_res, db, table).map(|(gc, ty, _)| (gc, ty))
    }

    pub fn field_ty_and_def(
        &self,
        owner_def: GlobalDefId,
        name: &str,
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
    ) -> Option<(u16, InferTyId, GlobalDefId)> {
        if let Ok(tuple_idx) = name.parse::<usize>() {
            let (owner_node, gc, inner_toks) = self.body_tokens_of(st, owner_def, CtorShapeKind::Tuple)?;
            let env =
                LowerTyEnv { st, file_res, db, local_defs: self, self_ty: None, impl_owner: None, impl_generics: 0, item_owner: Some(owner_node), in_body: false, sub_map: None };
            let mut cur_i = 0usize;
            let mut found = None;
            for_each_top_comma(inner_toks, |clause| {
                if found.is_some() {
                    return;
                }
                if let Some(ti) = skip_leading_attrs_vis(clause, 0).filter(|_| !self.is_left_out(clause)) {
                    if cur_i == tuple_idx {
                        let fdef = GlobalDefId::new(CrateId::LOCAL_OVERLAY, 0xB000_0000 | clause[ti].start);
                        found = Some((env.lower_tok_slice_ty(table, &clause[ti..], 0), fdef));
                    }
                    cur_i += 1;
                }
            });
            return found.map(|(t, d)| (gc, t, d));
        }
        let (owner_node, gc, inner_toks) = self.body_tokens_of(st, owner_def, CtorShapeKind::Record)?;
        let env = LowerTyEnv { st, file_res, db, local_defs: self, self_ty: None, impl_owner: None, impl_generics: 0, item_owner: Some(owner_node), in_body: false, sub_map: None };
        let mut found = None;
        for_each_top_comma(inner_toks, |clause| {
            if found.is_some() {
                return;
            }
            let Some(ni) = skip_leading_attrs_vis(clause, 0).filter(|_| !self.is_left_out(clause)) else {
                return;
            };
            if !matches!(clause[ni].kind, T::Ident | T::RawIdent) || norm_ident(clause[ni].text(st.src)) != name {
                return;
            }
            if let Some(ci) = next_sig_idx(clause, ni + 1).filter(|&i| clause[i].kind == T::Colon && !is_double_colon(clause, i)) {
                let fdef = GlobalDefId::new(CrateId::LOCAL_OVERLAY, 0xB000_0000 | clause[ni].start);
                found = Some((env.lower_tok_slice_ty(table, &clause[ci + 1..], 0), fdef));
            }
        });
        found.map(|(t, d)| (gc, t, d))
    }

    fn body_tokens_of<'s>(&self, st: &'s SyntaxTree<'_>, def: GlobalDefId, expected: CtorShapeKind) -> Option<(NodeId, u16, &'s [Token])> {
        if let Some(v) = self.variants.iter().find(|v| v.def == def && v.shape == expected) {
            return Some((v.enum_node, v.enum_generics, &st.tokens[v.tok_start as usize..v.tok_end as usize]));
        }
        let item = self.find_item_by_def(def).filter(|i| i.shape == expected)?;
        let tt = st.child(item.node, K::TokenTree)?;
        let toks = st.tokens_of(tt);
        let (open, close) = (next_sig_idx(toks, 0)?, rfind_sig_idx(toks)?);
        let inner = toks.get(open + 1..close)?;
        Some((item.node, item.generic_count, inner))
    }
}
