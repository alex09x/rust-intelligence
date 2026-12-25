/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Local CST associated-type projection (`Deref::Target` & `<T as Trait>::Assoc`) on [`LocalCstDefs`].

use super::bounds::named_in_bound;
use super::db::{TyDefDb, TyLangItem};
use super::local_defs::{count_cst_generics, LocalCstDefs};
use super::local_defs_assoc::{assoc_ty_in, is_for_any};
use super::lower_ty::{effective_target_def, LowerTyEnv};
use super::ty::{InferTyId, InferTyKind};
use super::uf_table::InlineTyBuf;
use super::{InferenceTable, MAX_NESTED_IMPLS};
use crate::name_res::{FileNameRes, GlobalDefId, ItemKind};
use crate::sema_fn::norm_ident;
use crate::syntax_kind::SyntaxKind as K;
use crate::token::TokenKind as T;
use crate::tree::{NodeId, SyntaxTree};

/// The head of an `impl` of the text that says what the associated type asked for is.
struct ImplHead {
    node: NodeId,
    generics: u16,
    self_ty: InferTyId,
    args: InlineTyBuf,
    /// The `type Name = …;` and what it is there.
    assoc: NodeId,
    value: NodeId,
}

impl LocalCstDefs {
    pub fn project_local_deref(&self, self_ty: InferTyId, st: &SyntaxTree<'_>, file_res: &FileNameRes, db: &dyn TyDefDb, table: &mut InferenceTable) -> Option<InferTyId> {
        let deref_tr = db.lang_item(TyLangItem::Deref).unwrap_or(GlobalDefId::NONE);
        self.project_local_assoc_by_name(deref_tr, "Deref", "Target", self_ty, &[], st, file_res, db, table, 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn project_trait_assoc(
        &self,
        trait_def: GlobalDefId,
        assoc_def: GlobalDefId,
        self_ty: InferTyId,
        trait_args: &[InferTyId],
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
    ) -> Option<InferTyId> {
        self.project_trait_assoc_rec(trait_def, assoc_def, self_ty, trait_args, st, file_res, db, table, 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn project_trait_assoc_rec(
        &self,
        trait_def: GlobalDefId,
        assoc_def: GlobalDefId,
        self_ty: InferTyId,
        trait_args: &[InferTyId],
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
        depth: u8,
    ) -> Option<InferTyId> {
        if let Some(own) = self.assoc_ty_of_impl(assoc_def, st, file_res, db, table, depth) {
            return Some(own);
        }
        let in_text = self.find_item_by_def(assoc_def).and_then(|i| st.child(i.node, K::Name)).map(|nn| norm_ident(st.text(nn)));
        let aname = in_text.or_else(|| db.assoc_ty_name(assoc_def))?;
        self.project_local_assoc_by_name(trait_def, "", aname, self_ty, trait_args, st, file_res, db, table, depth)
    }

    /// The associated type `item` that an `impl` of the text has for `self_ty`: `Index::Output`, `Iterator::Item`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn project_lang_assoc(
        &self,
        item: TyLangItem,
        self_ty: InferTyId,
        args: &[InferTyId],
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
    ) -> Option<InferTyId> {
        let (of, name) = item.assoc_ty().filter(|_| !self.impls.is_empty())?;
        self.project_by_name(db.lang_item(of)?, name, self_ty, args, st, file_res, db, table)
    }

    /// The same for the associated type `name` of the trait `of`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn project_by_name(
        &self,
        of: GlobalDefId,
        name: &str,
        self_ty: InferTyId,
        args: &[InferTyId],
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
    ) -> Option<InferTyId> {
        self.project_local_assoc_by_name(of, "", name, self_ty, args, st, file_res, db, table, 0)
    }

    /// What `Self::Item` is in an `impl` of the text that has the `type Item` of the number `def`.
    fn assoc_ty_of_impl(&self, def: GlobalDefId, st: &SyntaxTree<'_>, file_res: &FileNameRes, db: &dyn TyDefDb, table: &mut InferenceTable, depth: u8) -> Option<InferTyId> {
        let item = self.find_item_by_def(def).filter(|item| item.kind == ItemKind::TypeAlias && depth <= 10)?;
        let owner = item.impl_node.filter(|&owner| st.kind(owner) == K::Impl)?;
        let value = st.children(item.node).find(|&c| st.kind(c).is_type())?;
        let (impl_generics, self_ty) = self.lower_impl_self_ty(owner, st, file_res, db, table);
        let (impl_owner, item_owner) = (Some(owner), Some(item.node));
        let env = LowerTyEnv { st, file_res, db, local_defs: self, self_ty: Some(self_ty), impl_owner, impl_generics, item_owner, in_body: false, sub_map: None };
        Some(env.lower_cst_ty_rec(table, value, depth + 1))
    }

    #[allow(clippy::too_many_arguments)]
    fn project_local_assoc_by_name(
        &self,
        trait_def: GlobalDefId,
        fallback_trait_name: &str,
        assoc_name: &str,
        self_ty: InferTyId,
        args: &[InferTyId],
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
        depth: u8,
    ) -> Option<InferTyId> {
        if depth > 10 || table.nested_impls >= MAX_NESTED_IMPLS {
            return None;
        }
        table.nested_impls += 1;
        let found = self.project_by_impls(trait_def, fallback_trait_name, assoc_name, self_ty, args, st, file_res, db, table, depth);
        table.nested_impls -= 1;
        found
    }

    #[allow(clippy::too_many_arguments)]
    fn project_by_impls(
        &self,
        trait_def: GlobalDefId,
        fallback_trait_name: &str,
        assoc_name: &str,
        raw_self: InferTyId,
        actual_args: &[InferTyId],
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
        depth: u8,
    ) -> Option<InferTyId> {
        let actual_self = table.shallow_resolve(raw_self);
        if matches!(table.arena.kind(actual_self), InferTyKind::Unknown | InferTyKind::Infer(_) | InferTyKind::Param { .. } | InferTyKind::Alias { .. }) {
            return None;
        }
        let is_it = |of| trait_def.is_some() && of == trait_def;
        if let Some(written) = named_in_bound(actual_self, assoc_name, is_it, &table.arena, db, Some((self, st, file_res))) {
            return Some(written);
        }
        let args_have_infer = actual_args.iter().any(|&a| {
            let ra = table.shallow_resolve(a);
            matches!(table.arena.kind(ra), InferTyKind::Infer(_))
        });
        let heads = self.heads_of_impls((trait_def, fallback_trait_name), assoc_name, st, file_res, db, table);
        let is_for_all = |head: &ImplHead, table: &InferenceTable| matches!(table.arena.kind(head.self_ty), InferTyKind::Param { .. });
        let mut is_refused = false;
        // An `impl` for the type first, then those for all types. The heads of several can fit, then the bounds tell which one it is. One whose
        // bounds do not hold is taken after all others, for not all that makes them hold is known here.
        for (of_all, by_bounds) in [(false, true), (true, true), (false, false)] {
            if !by_bounds && !is_refused {
                break;
            }
            let is_choice = heads.iter().filter(|head| is_for_all(head, table) == of_all).count() > 1;
            let mut only: Option<(&ImplHead, InlineTyBuf)> = None;
            for head in &heads {
                if is_for_all(head, table) != of_all {
                    continue;
                }
                // Made before the snapshot, for what is known of them after it.
                let mut subst = InlineTyBuf::new();
                for _ in 0..head.generics {
                    subst.push(table.new_ty_var());
                }
                let (made, snap) = (table.vars.var_count(), table.start_snapshot());
                let inst_self = table.instantiate(head.self_ty, subst.as_slice());
                let mut ok = table.equate(actual_self, inst_self).is_ok();
                // The arguments of the trait, and those of the type itself: `<Emit as Mode>::Output<T>`.
                let (of_trait, of_type) = actual_args.split_at(actual_args.len().min(head.args.as_slice().len()));
                if ok && !actual_args.is_empty() {
                    ok = of_trait.len() == head.args.as_slice().len() && of_type.len() == count_cst_generics(st, head.assoc) as usize;
                    ok = ok
                        && of_trait.iter().zip(head.args.as_slice()).all(|(&actual, &arg)| {
                            let arg = table.instantiate(arg, subst.as_slice());
                            table.coerce(actual, arg).is_ok()
                        });
                }
                of_type.iter().for_each(|&arg| subst.push(arg));
                let is_for_any = is_for_any(&table.arena, head.self_ty);
                if ok && (is_for_any || (is_choice && by_bounds)) {
                    // With an argument that is not known yet, one whose bounds may hold is still a choice.
                    let is_open_ok = args_have_infer && !is_for_any;
                    ok = super::trait_solve::check_cst_impl_bounds_in_table(self, head.node, head.generics, subst.as_slice(), st, file_res, db, table, is_open_ok, depth + 1);
                    is_refused |= !ok && !is_for_any;
                }
                if !ok {
                    table.rollback_to(snap);
                    continue;
                }
                if !args_have_infer {
                    table.commit(snap);
                    return Some(self.value_in(head, subst.as_slice(), st, file_res, db, table, depth));
                }
                let mut known = InlineTyBuf::new();
                for &var in subst.as_slice() {
                    let bound = table.shallow_resolve(var);
                    let is_of_snapshot = matches!(table.arena.kind(bound), InferTyKind::Infer(var) if var.0 as usize >= made);
                    known.push(if is_of_snapshot { var } else { bound });
                }
                table.rollback_to(snap);
                if only.is_some() {
                    return None;
                }
                only = Some((head, known));
            }
            if let Some((head, known)) = only {
                return Some(self.value_in(head, known.as_slice(), st, file_res, db, table, depth));
            }
        }
        if trait_def.is_some() {
            if let Some(tr) = self.traits.iter().find(|t| t.def == trait_def) {
                if let Some(tbl) = st.child(tr.node, K::TypeBoundList) {
                    for tb in st.children(tbl).filter(|&c| st.kind(c) == K::TypeBound) {
                        let sup =
                            st.child(tb, K::Path).and_then(|p| file_res.path_tail_ref_in_st(st, p)).map_or(GlobalDefId::NONE, |r| super::lower_ty::effective_target_def(r.target));
                        if sup.is_some() {
                            if let Some(p) = self.project_local_assoc_by_name(sup, "", assoc_name, actual_self, &[], st, file_res, db, table, depth + 1) {
                                return Some(p);
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// The `impl`s of the text for the trait `of`, by its number or its name, that have an associated type `name`.
    fn heads_of_impls(
        &self,
        (of, of_name): (GlobalDefId, &str),
        name: &str,
        st: &SyntaxTree<'_>,
        file_res: &FileNameRes,
        db: &dyn TyDefDb,
        table: &mut InferenceTable,
    ) -> Vec<ImplHead> {
        let is_it = |def: GlobalDefId, node| (of.is_some() && def == of) || (!of_name.is_empty() && impl_trait_tail_name(st, node) == Some(of_name));
        let mut heads = Vec::new();
        for imp in &self.impls {
            if !imp.has_for || imp.is_negative || (imp.indexed_in_clean_db && of.is_some() && !of.is_overlay()) {
                continue;
            }
            // Its path tells that in most cases, and takes less time than the types of the head.
            let named = |path| file_res.path_tail_ref_in_st(st, path).map_or(GlobalDefId::NONE, |r| effective_target_def(r.target));
            if imp.trait_path.is_some_and(|path| !is_it(named(path), imp.node)) {
                continue;
            }
            let Some((def, args, self_ty)) = self.lower_trait_impl_header(imp.node, imp.impl_generics, st, file_res, db, table) else { continue };
            if self_ty == InferTyId::UNKNOWN || !is_it(def, imp.node) {
                continue;
            }
            let Some(assoc) = assoc_ty_in(st, imp.node, name) else { continue };
            let Some(value) = st.children(assoc).find(|&c| st.kind(c).is_type()) else { continue };
            heads.push(ImplHead { node: imp.node, generics: imp.impl_generics, self_ty, args, assoc, value });
        }
        heads
    }

    /// What the associated type in `head` is with `subst` for the parameters of the `impl` and of the type itself.
    #[allow(clippy::too_many_arguments)]
    fn value_in(&self, head: &ImplHead, subst: &[InferTyId], st: &SyntaxTree<'_>, file_res: &FileNameRes, db: &dyn TyDefDb, table: &mut InferenceTable, depth: u8) -> InferTyId {
        let (impl_owner, item_owner) = (Some(head.node), Some(head.assoc));
        let self_ty = Some(head.self_ty);
        let env = LowerTyEnv { st, file_res, db, local_defs: self, self_ty, impl_owner, impl_generics: head.generics, item_owner, in_body: false, sub_map: None };
        let raw = env.lower_cst_ty_rec(table, head.value, depth + 1);
        let value = table.instantiate(raw, subst);
        table.shallow_resolve(value)
    }
}

fn impl_trait_tail_name<'s>(st: &'s SyntaxTree<'s>, impl_node: NodeId) -> Option<&'s str> {
    let tr_ty = st.children(impl_node).find(|&c| st.kind(c).is_type())?;
    let p = st.child(tr_ty, K::Path)?;
    let tail = st.children(p).filter(|&c| st.kind(c) == K::PathSegment).last()?;
    let (_, tok) = st.own_tokens(tail).find(|(_, t)| matches!(t.kind, T::Ident | T::RawIdent))?;
    Some(norm_ident(tok.text(st.src)))
}
