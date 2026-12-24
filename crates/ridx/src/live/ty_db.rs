/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the types of the live engine are made of. An item that a text of the crate has in another form than the index is asked for
//! there (see [`super::changed_texts`]), all others in the index.

use ridx_syntax::name_res::{GlobalDefId, ImplTargetKey};
use ridx_syntax::ty_infer::{CtorShapeKind, InferTyArena, InferTyId, MethodCand, StdMacroTy, TraitAssocFnMeta, TyDefDb, TyLangItem, UnionFindTable, WhereObligation};

use super::v5_db::RidxV5ItemDb;

impl TyDefDb for RidxV5ItemDb<'_> {
    fn fn_sig(&self, def: GlobalDefId, arena: &mut InferTyArena, inputs: &mut Vec<InferTyId>) -> Option<(u16, InferTyId)> {
        self.in_text_of(def, |text| text.fn_sig(def, arena, inputs)).or_else(|| self.v5_fn_sig(def, arena, inputs))
    }

    fn def_ty(&self, def: GlobalDefId, arena: &mut InferTyArena) -> Option<(u16, CtorShapeKind, InferTyId)> {
        self.in_text_of(def, |text| text.def_ty(def, arena)).or_else(|| self.v5_def_ty(def, arena))
    }

    fn ctor_tuple_fields(&self, def: GlobalDefId, arena: &mut InferTyArena, fields: &mut Vec<InferTyId>) -> Option<u16> {
        self.in_text_of(def, |text| text.ctor_tuple_fields(def, arena, fields)).or_else(|| self.v5_ctor_tuple_fields(def, arena, fields))
    }

    fn field_ty(&self, owner: GlobalDefId, name: &str, arena: &mut InferTyArena) -> Option<(u16, InferTyId)> {
        self.field_ty_and_def(owner, name, arena).map(|(generics, ty, _)| (generics, ty))
    }

    fn field_ty_and_def(&self, owner: GlobalDefId, name: &str, arena: &mut InferTyArena) -> Option<(u16, InferTyId, GlobalDefId)> {
        self.in_text_of(owner, |text| text.field_ty_and_def(owner, name, arena)).or_else(|| self.v5_field_ty_and_def(owner, name, arena))
    }

    fn lang_item(&self, item: TyLangItem) -> Option<GlobalDefId> {
        self.ty_tables.lang_to_gid.get(&(item as u16)).copied()
    }

    fn lang_item_of_def(&self, def: GlobalDefId) -> Option<TyLangItem> {
        self.ty_tables.gid_to_lang.get(&self.canonical_def(def)).copied()
    }

    fn cstr_def(&self) -> Option<GlobalDefId> {
        self.ty_tables.cstr_gid
    }

    fn project_assoc_ty(&self, item: TyLangItem, self_ty: InferTyId, args: &[InferTyId], arena: &mut InferTyArena, vars: &mut UnionFindTable) -> Option<InferTyId> {
        let (of, name) = item.assoc_ty()?;
        let of = self.lang_item(of)?;
        let in_text = self.in_texts(false, |text| text.project(of, name, self_ty, args, arena, vars));
        in_text.or_else(|| self.project_by_trait_and_name(of, name, self_ty, args, arena, vars))
    }

    fn project_trait_assoc(
        &self,
        of: GlobalDefId,
        assoc: GlobalDefId,
        self_ty: InferTyId,
        args: &[InferTyId],
        arena: &mut InferTyArena,
        vars: &mut UnionFindTable,
    ) -> Option<InferTyId> {
        let in_text = if assoc.is_some() { self.in_texts(false, |text| text.project_trait_assoc(of, assoc, self_ty, args, arena, vars)) } else { None };
        in_text.or_else(|| self.v5_project_trait_assoc(of, assoc, self_ty, args, arena, vars))
    }

    fn param_fn_bound(&self, owner: GlobalDefId, param: u16, arena: &mut InferTyArena, inputs: &mut Vec<InferTyId>) -> Option<(TyLangItem, InferTyId)> {
        self.in_text_of(owner, |text| text.param_fn_bound(owner, param, arena, inputs)).or_else(|| self.v5_param_fn_bound(owner, param, arena, inputs))
    }

    fn inherent_method_cands(&self, target: ImplTargetKey, name: &str, arena: &mut InferTyArena, out: &mut Vec<MethodCand>) {
        self.in_texts::<()>(false, |text| {
            text.inherent_method_cands(target, name, arena, out);
            None
        });
        self.v5_inherent_method_cands(target, name, out);
    }

    fn trait_impl_method_cands(
        &self,
        target: ImplTargetKey,
        of: GlobalDefId,
        name: &str,
        step: InferTyId,
        arena: &mut InferTyArena,
        vars: &mut UnionFindTable,
        out: &mut Vec<MethodCand>,
    ) {
        self.in_texts::<()>(false, |text| {
            text.trait_impl_method_cands(target, of, name, step, arena, vars, out);
            None
        });
        self.v5_trait_impl_method_cands(target, of, name, step, arena, vars, out);
    }

    fn trait_decl_method_cand(&self, of: GlobalDefId, args: &[InferTyId], self_ty: InferTyId, name: &str, arena: &mut InferTyArena) -> Option<MethodCand> {
        let in_text = self.in_text_of(of, |text| text.trait_decl_method_cand(of, args, self_ty, name, arena));
        in_text.or_else(|| self.v5_trait_decl_method_cand(of, args, self_ty, name, arena))
    }

    fn trait_supertraits(&self, of: GlobalDefId, out: &mut Vec<GlobalDefId>) {
        let in_text = self.in_text_of(of, |text| {
            text.trait_supertraits(of, out);
            Some(())
        });
        in_text.unwrap_or_else(|| self.v5_trait_supertraits(of, out));
    }

    fn trait_shape(&self, of: GlobalDefId, names: &mut Vec<String>, above: &mut Vec<GlobalDefId>) -> u16 {
        if let Some((text, declared)) = self.text_declaring(of, true) {
            let own = declared.defs().assoc_types(of, text.parsed.tree()).unwrap_or_default();
            names.extend(own.into_iter().map(str::to_string));
            self.ask(text, |text| {
                text.trait_supertraits(of, above);
                Some(())
            });
            return declared.defs().trait_params(of).unwrap_or(0);
        }
        self.v5_trait_supertraits(of, above);
        let of = self.canonical_def(of);
        names.extend(self.ty_tables.trait_type_names.get(&of).into_iter().flatten().map(|name| name.as_str(self.ws).to_string()));
        self.ty_tables.trait_non_lt_gc.get(&of).copied().unwrap_or(0)
    }

    fn param_trait_bounds(&self, owner: GlobalDefId, param: u16, out: &mut Vec<GlobalDefId>) {
        self.v5_param_trait_bounds(owner, param, out);
    }

    fn assoc_ty_parent_trait(&self, assoc: GlobalDefId) -> Option<GlobalDefId> {
        self.in_text_of(assoc, |text| text.assoc_ty_parent_trait(assoc)).or_else(|| self.v5_assoc_ty_parent_trait(assoc))
    }

    fn assoc_ty_name(&self, assoc: GlobalDefId) -> Option<&str> {
        let in_text = self.text_of(assoc).and_then(|(text, declared)| declared.name_of(text.parsed.tree(), assoc));
        in_text.or_else(|| self.ty_tables.assoc_ty_names.get(&self.canonical_def(assoc)).map(|name| name.as_str(self.ws)))
    }

    fn assoc_ty_trait_bounds(&self, assoc: GlobalDefId, out: &mut Vec<GlobalDefId>) {
        let in_text = self.in_text_of(assoc, |text| {
            text.assoc_ty_trait_bounds(assoc, out);
            Some(())
        });
        in_text.unwrap_or_else(|| self.v5_assoc_ty_trait_bounds(assoc, out));
    }

    fn check_blanket_method_bounds(&self, cand: &MethodCand, subst: &[InferTyId], arena: &mut InferTyArena, vars: &mut UnionFindTable) -> bool {
        let in_text = self.in_text_with(cand.impl_owner, |text, node| Some(text.bounds_hold(node, subst, arena, vars)));
        in_text.unwrap_or_else(|| self.v5_check_blanket_method_bounds(cand, subst, arena, vars))
    }

    fn trait_of_assoc_fn(&self, def: GlobalDefId) -> Option<TraitAssocFnMeta> {
        self.in_text_of(def, |text| text.trait_of_assoc_fn(def)).or_else(|| self.v5_trait_of_assoc_fn(def))
    }

    fn refine_inherent_assoc_fn(&self, def: GlobalDefId, qself: InferTyId, arena: &mut InferTyArena, vars: &mut UnionFindTable) -> GlobalDefId {
        self.v5_refine_inherent_assoc_fn(def, qself, arena, vars)
    }

    fn trait_assoc_fn_by_name(&self, of: GlobalDefId, name: &str) -> Option<TraitAssocFnMeta> {
        self.in_text_of(of, |text| text.trait_assoc_fn_by_name(of, name)).or_else(|| self.v5_trait_assoc_fn_by_name(of, name))
    }

    fn owner_where_obligations(&self, owner: GlobalDefId, arena: &mut InferTyArena, out: &mut Vec<WhereObligation>) {
        let in_text = self.in_text_of(owner, |text| {
            text.owner_where_obligations(owner, arena, out);
            Some(())
        });
        in_text.unwrap_or_else(|| self.v5_owner_where_obligations(owner, arena, out));
    }

    fn impl_trait_bounds(&self, cand: &MethodCand, arena: &mut InferTyArena, out: &mut Vec<WhereObligation>) {
        let in_text = self.in_text_with(cand.impl_owner, |text, node| {
            text.impl_trait_bounds(node, arena, out);
            Some(())
        });
        in_text.unwrap_or_else(|| self.v5_impl_trait_bounds(cand, arena, out));
    }

    fn solve_trait_obligation(&self, of: GlobalDefId, self_ty: InferTyId, args: &[InferTyId], arena: &mut InferTyArena, vars: &mut UnionFindTable) -> bool {
        self.v5_solve_trait_obligation(of, self_ty, args, arena, vars)
    }

    fn project_param_assoc(&self, owner: GlobalDefId, param: u16, of: GlobalDefId, assoc: GlobalDefId, args: &[InferTyId], arena: &mut InferTyArena) -> Option<InferTyId> {
        self.v5_project_param_assoc(owner, param, of, assoc, args, arena)
    }

    fn generic_param_default_ty(&self, def: GlobalDefId, param: u16, arena: &mut InferTyArena) -> Option<InferTyId> {
        self.in_text_of(def, |text| text.generic_param_default_ty(def, param, arena)).or_else(|| self.v5_generic_param_default_ty(def, param, arena))
    }

    fn std_macro_ty(&self, kind: StdMacroTy, arena: &mut InferTyArena) -> Option<InferTyId> {
        self.v5_std_macro_ty(kind, arena)
    }
}
