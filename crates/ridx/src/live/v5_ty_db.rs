/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the index answers to [`ridx_syntax::ty_infer::TyDefDb`]: from its `FnSigEntry`, `DefTyEntry`, `FieldEntry`, `ImplEntry` and
//! `WherePredEntry`, and from [`super::v5_ty_tables::V5TyTables`]. See [`super::ty_db`].

use ridx_format::{CtorShape, DefKind, TyKindView, WherePredKind};
use ridx_syntax::name_res::{CrateId, GlobalDefId, ImplTargetKey};
use ridx_syntax::ty_infer::uf_table::InlineTyBuf;
use ridx_syntax::ty_infer::{CtorShapeKind, InferTyArena, InferTyId, InferTyKind, MethodCand, TyDefDb, TyLangItem, UnionFindTable};

use super::query_dot::canon_head;
use super::v5_db::RidxV5ItemDb;
use super::v5_ty_lower::{lower_generic_args, lower_v5_ty, ParamRemap};
use super::v5_ty_tables::fnv1a_str;

impl RidxV5ItemDb<'_> {
    pub(super) fn v5_fn_sig(&self, raw_def: GlobalDefId, arena: &mut InferTyArena, inputs_out: &mut Vec<InferTyId>) -> Option<(u16, InferTyId)> {
        let def = self.canonical_def(raw_def);
        let r_idx = def.krate.0 as usize;
        let reader = self.reader_with(def)?;
        let sig = reader.fn_sig_for_def(def.index)?;
        let gen_owner = reader.def_ty_for_def(def.index).and_then(|dt| dt.parent_def_index()).unwrap_or(def.index);
        let remap = if gen_owner != def.index { ParamRemap::for_def(self, r_idx, gen_owner, false, arena) } else { ParamRemap::for_def(self, r_idx, def.index, false, arena) };
        let va = reader.ty_arena();
        inputs_out.clear();
        for inp in sig.inputs() {
            inputs_out.push(lower_v5_ty(self, r_idx, va, inp, &remap, arena));
        }
        let out = lower_v5_ty(self, r_idx, va, sig.output(), &remap, arena);
        Some((remap.non_lt_count, out))
    }

    pub(super) fn v5_def_ty(&self, raw_def: GlobalDefId, arena: &mut InferTyArena) -> Option<(u16, CtorShapeKind, InferTyId)> {
        let def = self.canonical_def(raw_def);
        let r_idx = def.krate.0 as usize;
        let reader = self.reader_with(def)?;
        let dt = reader.def_ty_for_def(def.index)?;
        let gen_owner = dt.parent_def_index().unwrap_or(def.index);
        let remap = ParamRemap::for_def(self, r_idx, gen_owner, false, arena);
        let shape = match dt.ctor_shape() {
            CtorShape::None => CtorShapeKind::None,
            CtorShape::Unit => CtorShapeKind::Unit,
            CtorShape::Tuple => CtorShapeKind::Tuple,
            CtorShape::Record => CtorShapeKind::Record,
        };
        let ty = lower_v5_ty(self, r_idx, reader.ty_arena(), dt.ty(), &remap, arena);
        Some((remap.non_lt_count, shape, ty))
    }

    pub(super) fn v5_ctor_tuple_fields(&self, raw_def: GlobalDefId, arena: &mut InferTyArena, fields_out: &mut Vec<InferTyId>) -> Option<u16> {
        let def = self.canonical_def(raw_def);
        let r_idx = def.krate.0 as usize;
        let reader = self.reader_with(def)?;
        let dt = reader.def_ty_for_def(def.index)?;
        if dt.ctor_shape() != CtorShape::Tuple {
            return None;
        }
        if let Some((gc, _)) = self.v5_fn_sig(def, arena, fields_out) {
            return Some(gc);
        }
        let gen_owner = dt.parent_def_index().unwrap_or(def.index);
        let remap = ParamRemap::for_def(self, r_idx, gen_owner, false, arena);
        let va = reader.ty_arena();
        fields_out.clear();
        for fv in reader.fields_for_owner(def.index) {
            fields_out.push(lower_v5_ty(self, r_idx, va, fv.ty, &remap, arena));
        }
        Some(remap.non_lt_count)
    }

    pub(super) fn v5_field_ty_and_def(&self, raw_owner: GlobalDefId, name: &str, arena: &mut InferTyArena) -> Option<(u16, InferTyId, GlobalDefId)> {
        let owner = self.canonical_def(raw_owner);
        let r_idx = owner.krate.0 as usize;
        let reader = self.ws.readers().get(r_idx)?;
        // A field with a number has no definition of its own.
        let fv = reader.find_field(owner.index, name).filter(|fv| !self.is_stale(fv.def_index.map_or(owner, |di| GlobalDefId::new(owner.krate, di))))?;
        let gen_owner = reader.def_ty_for_def(owner.index).and_then(|dt| dt.parent_def_index()).unwrap_or(owner.index);
        let remap = ParamRemap::for_def(self, r_idx, gen_owner, false, arena);
        let fty = lower_v5_ty(self, r_idx, reader.ty_arena(), fv.ty, &remap, arena);
        // Of a private field of the standard library the index has the type alone.
        let of_itself = if name.starts_with(|c: char| c.is_ascii_digit()) { owner } else { GlobalDefId::NONE };
        let fgid = fv.def_index.map_or(of_itself, |di| GlobalDefId::new(CrateId(r_idx as u32), di));
        Some((remap.non_lt_count, fty, fgid))
    }

    pub(super) fn v5_project_trait_assoc(
        &self,
        trait_def: GlobalDefId,
        assoc_def: GlobalDefId,
        self_ty: InferTyId,
        trait_args: &[InferTyId],
        arena: &mut InferTyArena,
        vars: &mut UnionFindTable,
    ) -> Option<InferTyId> {
        let tgid = self.canonical_def(trait_def);
        let agid = self.canonical_def(assoc_def);
        if !tgid.is_some() && !agid.is_some() {
            let cur = vars.shallow_resolve(arena, self_ty);
            if let InferTyKind::Slice(elem) = arena.kind(cur) {
                let re = vars.shallow_resolve(arena, elem);
                if trait_args.first().is_some_and(|&ta| vars.shallow_resolve(arena, ta) == InferTyId::STR_REF)
                    || (!arena.flags(re).has_param()
                        && (re == InferTyId::STR_REF
                            || re == InferTyId::STR
                            || matches!(arena.kind(re), InferTyKind::Adt { def, .. } if self.lang_item_of_def(def) == Some(TyLangItem::String))))
                {
                    return self.v5_std_macro_ty(ridx_syntax::ty_infer::StdMacroTy::String, arena);
                }
                if let InferTyKind::Ref { inner, .. } = arena.kind(re) {
                    if let InferTyKind::Slice(se) = arena.kind(vars.shallow_resolve(arena, inner)) {
                        return self.v5_std_macro_ty(ridx_syntax::ty_infer::StdMacroTy::Vec(se), arena);
                    }
                }
            }
            return None;
        }
        let aname = self.ty_tables.assoc_ty_names.get(&agid)?.as_str(self.ws);
        self.project_by_trait_and_name(tgid, aname, self_ty, trait_args, arena, vars)
    }

    pub(super) fn v5_param_fn_bound(&self, raw_owner: GlobalDefId, param_idx: u16, arena: &mut InferTyArena, inputs_out: &mut Vec<InferTyId>) -> Option<(TyLangItem, InferTyId)> {
        let owner = self.canonical_def(raw_owner);
        let r_idx = owner.krate.0 as usize;
        let reader = self.reader_with(owner)?;
        let remap = ParamRemap::for_def(self, r_idx, owner.index, false, arena);
        let va = reader.ty_arena();

        let mut fn_tr: Option<(TyLangItem, GlobalDefId, InlineTyBuf)> = None;
        let mut out_rhs: Option<InferTyId> = None;
        for wp in self.iter_owner_where_preds(r_idx, owner.index) {
            match wp.kind() {
                WherePredKind::TraitBound if !wp.is_negative() => {
                    let TyKindView::Param { index, .. } = va.kind(wp.lhs_ty()) else {
                        continue;
                    };
                    if remap.dense_idx_of(index, arena) != Some(param_idx) {
                        continue;
                    }
                    let Some(td) = wp.trait_def() else {
                        continue;
                    };
                    let tgid = self.ty_def_gid(r_idx, td);
                    let Some(tl) = self.lang_item_of_def(tgid).filter(|l| l.is_fn_trait()) else {
                        continue;
                    };
                    let mut targs = InlineTyBuf::new();
                    lower_generic_args(self, r_idx, va, wp.trait_args(), &remap, arena, &mut targs, 1);
                    fn_tr = Some((tl, tgid, targs));
                }
                WherePredKind::ProjectionEq => {
                    let TyKindView::Param { index, .. } = va.kind(wp.lhs_ty()) else {
                        continue;
                    };
                    if remap.dense_idx_of(index, arena) == Some(param_idx) && wp.assoc_name() == Some("Output") {
                        if let Some(rhs) = wp.rhs_ty() {
                            out_rhs = Some(lower_v5_ty(self, r_idx, va, rhs, &remap, arena));
                        }
                    }
                }
                _ => {}
            }
        }
        let (tl, _tgid, targs) = fn_tr?;
        inputs_out.clear();
        if let Some(&tup) = targs.as_slice().first() {
            match arena.kind(tup) {
                InferTyKind::Tuple(r) => inputs_out.extend_from_slice(arena.slice(r)),
                _ if tup == InferTyId::UNIT => {}
                _ => inputs_out.push(tup),
            }
        }
        Some((tl, out_rhs.unwrap_or(InferTyId::UNIT)))
    }

    pub(super) fn v5_inherent_method_cands(&self, target: ImplTargetKey, method_name: &str, out: &mut Vec<MethodCand>) {
        let key = (canon_head(self, target), fnv1a_str(method_name));
        if let ImplTargetKey::Adt(def) = key.0 {
            self.asks(def);
        }
        let list = self.ty_tables.inherent_slice(&key);
        for info in list.iter().filter(|i| i.name.as_str(self.ws) == method_name) {
            let mdef = GlobalDefId::new(CrateId(info.r_idx), info.method_didx);
            if !out.iter().any(|c| c.method_def == mdef) && !self.is_stale(mdef) {
                out.push(MethodCand {
                    method_def: mdef,
                    trait_def: GlobalDefId::NONE,
                    bound_owner_def: mdef,
                    impl_owner: GlobalDefId::NONE,
                    container_generics: info.impl_gc,
                    method_generics: info.method_gc,
                    has_fixed_trait_subst: false,
                    fixed_self_ty: InferTyId::NONE,
                    fixed_trait_args: ridx_syntax::ty_infer::TySliceRange::EMPTY,
                    is_blanket_impl: false,
                    cst_fn_node: u32::MAX,
                });
            }
        }
    }

    /// The method `name` that the trait `of` declares itself, with the numbers of parameters of the trait and of the method. One that was
    /// added since is in a text.
    fn method_of_trait(&self, of: GlobalDefId, name: &str, arena: &mut InferTyArena) -> Option<(GlobalDefId, u16, u16)> {
        self.asks(of);
        let known = self.ty_tables.trait_assoc_fns.get(&(of, fnv1a_str(name))).filter(|known| known.has_self && known.name.as_str(self.ws) == name);
        let known = known.map(|known| (GlobalDefId::new(of.krate, known.method_didx), known.trait_gc, known.method_gc));
        known.filter(|&(method, ..)| !self.is_stale(method)).or_else(|| {
            let added = self.in_texts(true, |text| text.method_of_trait(of, name, arena))?;
            Some((added.method_def, added.fixed_trait_args.len, added.method_generics))
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn v5_trait_impl_method_cands(
        &self,
        raw_target: ImplTargetKey,
        raw_trait: GlobalDefId,
        method_name: &str,
        step_ty: InferTyId,
        arena: &mut InferTyArena,
        vars: &mut UnionFindTable,
        out: &mut Vec<MethodCand>,
    ) {
        let trait_def = self.canonical_def(raw_trait);
        let target = canon_head(self, raw_target);
        let Some((trait_mdef, trait_gc, method_gc)) = self.method_of_trait(trait_def, method_name, arena) else { return };
        let impls = if target == ImplTargetKey::Param { self.ty_tables.blanket_impls(&trait_def) } else { self.ty_tables.concrete_impls(&(trait_def, target)) };
        if impls.is_empty() {
            return;
        }

        for imp in impls {
            let imp_owner = GlobalDefId::new(CrateId(imp.r_idx), imp.impl_idx);
            if imp.is_blanket && out.iter().any(|c| c.impl_owner == imp_owner) {
                continue;
            }
            let Some((raw_self, raw_targs)) = self.probe_impl_compat(imp, step_ty, arena, vars) else { continue };
            let r_idx = imp.r_idx as usize;
            let reader = &self.ws.readers()[r_idx];
            let Some(iv) = reader.impl_view(imp.impl_idx) else { continue };
            let over_didx = iv.assoc_def_indices().find(|&adidx| {
                reader
                    .definitions()
                    .get(adidx as usize)
                    .is_some_and(|ad| DefKind::from(ad.kind) == DefKind::AssocFn && reader.get_str(ad.name_offset()).trim_start_matches("r#") == method_name)
            });
            if let Some(mdidx) = over_didx {
                let mdef = GlobalDefId::new(CrateId(imp.r_idx), mdidx);
                if !out.iter().any(|c| c.method_def == mdef && !c.has_fixed_trait_subst) {
                    let mgc = super::v5_ty_tables::count_def_non_lt_non_self(reader, mdidx);
                    out.push(MethodCand {
                        method_def: mdef,
                        trait_def,
                        bound_owner_def: mdef,
                        impl_owner: imp_owner,
                        container_generics: imp.impl_gc,
                        method_generics: mgc,
                        has_fixed_trait_subst: false,
                        fixed_self_ty: InferTyId::NONE,
                        fixed_trait_args: ridx_syntax::ty_infer::TySliceRange::EMPTY,
                        is_blanket_impl: imp.is_blanket,
                        cst_fn_node: u32::MAX,
                    });
                }
            } else {
                let mut padded = InlineTyBuf::new();
                for i in 0..trait_gc as usize {
                    padded.push(raw_targs.as_slice().get(i).copied().unwrap_or(InferTyId::UNKNOWN));
                }
                let args_r = arena.intern_slice(padded.as_slice());
                out.push(MethodCand {
                    method_def: trait_mdef,
                    trait_def,
                    bound_owner_def: trait_mdef,
                    impl_owner: imp_owner,
                    container_generics: imp.impl_gc,
                    method_generics: method_gc,
                    has_fixed_trait_subst: true,
                    fixed_self_ty: raw_self,
                    fixed_trait_args: args_r,
                    is_blanket_impl: imp.is_blanket,
                    cst_fn_node: u32::MAX,
                });
            }
        }
    }

    pub(super) fn v5_trait_decl_method_cand(
        &self,
        raw_trait: GlobalDefId,
        trait_args: &[InferTyId],
        self_ty: InferTyId,
        method_name: &str,
        arena: &mut InferTyArena,
    ) -> Option<MethodCand> {
        let mut trait_def = self.canonical_def(raw_trait);
        self.asks(trait_def);
        let nh = fnv1a_str(method_name);
        let tm = match self.ty_tables.trait_assoc_fns.get(&(trait_def, nh)).filter(|i| i.has_self && i.name.as_str(self.ws) == method_name) {
            Some(tm) => tm,
            None => {
                let supers = self.trait_supertraits.get(&trait_def)?;
                let (cs, hit) = supers.iter().find_map(|&s| {
                    let cs = self.canonical_def(s);
                    self.asks(cs);
                    self.ty_tables.trait_assoc_fns.get(&(cs, nh)).filter(|i| i.has_self && i.name.as_str(self.ws) == method_name).map(|h| (cs, h))
                })?;
                trait_def = cs;
                hit
            }
        };
        let mut padded = InlineTyBuf::new();
        for i in 0..tm.trait_gc as usize {
            padded.push(trait_args.get(i).copied().unwrap_or(InferTyId::NONE));
        }
        let args_r = arena.intern_slice(padded.as_slice());
        let mdef = Some(GlobalDefId::new(trait_def.krate, tm.method_didx)).filter(|&method| !self.is_stale(method))?;
        Some(MethodCand {
            method_def: mdef,
            trait_def,
            bound_owner_def: mdef,
            impl_owner: GlobalDefId::NONE,
            container_generics: 0,
            method_generics: tm.method_gc,
            has_fixed_trait_subst: true,
            fixed_self_ty: self_ty,
            fixed_trait_args: args_r,
            is_blanket_impl: false,
            cst_fn_node: u32::MAX,
        })
    }

    pub(super) fn v5_trait_supertraits(&self, raw_trait: GlobalDefId, out: &mut Vec<GlobalDefId>) {
        let trait_def = self.canonical_def(raw_trait);
        self.asks(trait_def);
        if let Some(supers) = self.trait_supertraits.get(&trait_def).filter(|_| !self.is_stale(trait_def)) {
            for &s in supers {
                let cs = self.canonical_def(s);
                if cs.is_some() && !out.contains(&cs) {
                    out.push(cs);
                }
            }
        }
    }
}
