/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which `impl` of the index gives a type a trait, for an associated type that this `impl` alone tells.

use ridx_syntax::name_res::GlobalDefId;
use ridx_syntax::ty_infer::autoderef::impl_target_key_of_ty;
use ridx_syntax::ty_infer::uf_table::InlineTyBuf;
use ridx_syntax::ty_infer::{unify, InferTyArena, InferTyId, InferTyKind, TyVarKind, UnionFindTable};

use super::query_dot::canon_head;
use super::v5_db::RidxV5ItemDb;
use super::v5_ty_inst::instantiate_v5;
use super::v5_ty_lower::{lower_generic_args, lower_v5_ty, ParamRemap};
use super::v5_ty_tables::{fnv1a_str, TraitImplInfo};

/// The head of an `impl` that fits a type and the arguments of the trait.
struct Fitting<'a> {
    imp: &'a TraitImplInfo,
    remap: ParamRemap,
    /// What stands for the parameters of the `impl`.
    subst: InlineTyBuf,
    /// The type of the `impl` with these.
    self_ty: InferTyId,
    /// The arguments of the trait as the `impl` has them.
    args: InlineTyBuf,
}

impl RidxV5ItemDb<'_> {
    /// What the associated type `name` of the trait `of` is for `self_ty` and the arguments `args` of the trait.
    ///
    /// The heads of several can fit, as those of `Join<&str> for [S]` and `Join<&T> for [V]` do for a separator that is a `&str`. Then the one
    /// whose bounds hold is taken. When none is left, the first with a fitting head is, for not all that makes a bound hold is known here.
    pub(super) fn assoc_ty_by_impls(
        &self,
        (of, name): (GlobalDefId, &str),
        self_ty: InferTyId,
        args: &[InferTyId],
        arena: &mut InferTyArena,
        vars: &mut UnionFindTable,
        depth: u8,
    ) -> Option<InferTyId> {
        let head = canon_head(self, impl_target_key_of_ty(arena, self_ty));
        let of_type = self.ty_tables.concrete_impls(&(of, head));
        let is_open = args.iter().any(|&arg| matches!(arena.kind(vars.shallow_resolve(arena, arg)), InferTyKind::Infer(_)));
        if is_open && of_type.len() > 1 && !self.is_one_fitting(of_type, self_ty, args, arena, vars, depth) {
            return None;
        }
        let arity = self.callable_input_arity(self_ty, arena);
        let takes_other = |imp: &TraitImplInfo| imp.fn_bound_arity != u8::MAX && arity.is_some_and(|arity| arity != imp.fn_bound_arity);
        let mut refused = None;
        for imp in of_type.iter().chain(self.ty_tables.blanket_impls(&of)).filter(|imp| !takes_other(imp) && !self.is_impl_stale(imp)) {
            let before = vars.start_snapshot();
            if let Some(fitting) = self.fitting(imp, self_ty, args, arena, vars) {
                if (imp.is_blanket || of_type.len() > 1) && !self.do_bounds_hold(&fitting, false, arena, vars, depth) {
                    refused = refused.or(Some(imp).filter(|imp| !imp.is_blanket));
                } else if let Some(found) = self.assoc_ty_of(&fitting, (of, name), arena, vars, depth) {
                    vars.commit(before);
                    return Some(vars.shallow_resolve(arena, found));
                }
            }
            vars.rollback_to(before);
        }
        let before = vars.start_snapshot();
        let found = self.fitting(refused?, self_ty, args, arena, vars).and_then(|fitting| self.assoc_ty_of(&fitting, (of, name), arena, vars, depth));
        match found {
            Some(found) => {
                vars.commit(before);
                Some(vars.shallow_resolve(arena, found))
            }
            None => {
                vars.rollback_to(before);
                None
            }
        }
    }

    /// Whether one of `impls` is left for `args` that are not all known yet: by its head, or by its bounds where the heads of several fit.
    fn is_one_fitting(&self, impls: &[TraitImplInfo], self_ty: InferTyId, args: &[InferTyId], arena: &mut InferTyArena, vars: &mut UnionFindTable, depth: u8) -> bool {
        let mut count = |by_bounds: bool| {
            let fits = |imp: &&TraitImplInfo| {
                let before = vars.start_snapshot();
                let fitting = self.fitting(imp, self_ty, args, arena, vars);
                let fits = fitting.is_some_and(|fitting| !by_bounds || self.do_bounds_hold(&fitting, true, arena, vars, depth));
                vars.rollback_to(before);
                fits
            };
            impls.iter().filter(|imp| !self.is_impl_stale(imp)).filter(fits).take(2).count()
        };
        count(false) < 2 || count(true) == 1
    }

    /// `imp` with variables in place of its parameters, when its type is `self_ty` and it takes `args` for the arguments of the trait.
    fn fitting<'a>(&self, imp: &'a TraitImplInfo, self_ty: InferTyId, args: &[InferTyId], arena: &mut InferTyArena, vars: &mut UnionFindTable) -> Option<Fitting<'a>> {
        let krate = imp.r_idx as usize;
        let reader = &self.ws.readers()[krate];
        let (view, types) = (reader.impl_view(imp.impl_idx)?, reader.ty_arena());
        let remap = ParamRemap::for_impl(self, krate, imp.impl_idx, arena);
        let written = lower_v5_ty(self, krate, types, view.self_ty(), &remap, arena);
        let mut written_args = InlineTyBuf::new();
        lower_generic_args(self, krate, types, view.trait_args(), &remap, arena, &mut written_args, 1);

        let mut subst = InlineTyBuf::new();
        for _ in 0..imp.impl_gc {
            subst.push(vars.new_var(arena, TyVarKind::General).1);
        }
        if let Some((param, len)) = arena.extract_array_const_param(written, self_ty) {
            subst.set(param, arena.mk_array(InferTyId::NEVER, len));
        }
        let own = instantiate_v5(arena, written, subst.as_slice(), 0);
        unify::equate(arena, vars, self_ty, own).ok()?;
        // One with fewer arguments than were asked for goes by its type alone.
        if written_args.as_slice().len() >= args.len() {
            for (&arg, &written) in args.iter().zip(written_args.as_slice()) {
                let written = instantiate_v5(arena, written, subst.as_slice(), 0);
                unify::coerce(arena, vars, arg, written).ok()?;
            }
        }
        Some(Fitting { imp, remap, subst, self_ty: own, args: written_args })
    }

    /// Whether the bounds of the `impl` hold. With `is_open_ok` also when that hangs on a type that is not known yet.
    fn do_bounds_hold(&self, fitting: &Fitting<'_>, is_open_ok: bool, arena: &mut InferTyArena, vars: &mut UnionFindTable, depth: u8) -> bool {
        let Fitting { imp, remap, subst, .. } = fitting;
        self.check_impl_where_bounds_ext(imp.r_idx as usize, imp.impl_idx, remap, subst.as_slice(), arena, vars, is_open_ok, depth)
    }

    /// The associated type `name` of the trait `of` in the `impl`, or the one that the trait has for all that say nothing else.
    fn assoc_ty_of(&self, fitting: &Fitting<'_>, (of, name): (GlobalDefId, &str), arena: &mut InferTyArena, vars: &mut UnionFindTable, depth: u8) -> Option<InferTyId> {
        let Fitting { imp, remap, subst, .. } = fitting;
        let krate = imp.r_idx as usize;
        let reader = &self.ws.readers()[krate];
        if subst.as_slice().iter().any(|&var| matches!(arena.kind(vars.shallow_resolve(arena, var)), InferTyKind::Infer(_))) {
            self.eval_impl_proj_eqs(krate, imp.impl_idx, remap, subst.as_slice(), arena, vars, depth + 1);
        }
        if let Some(written) = reader.impl_view(imp.impl_idx)?.find_assoc_ty(name) {
            let written = lower_v5_ty(self, krate, reader.ty_arena(), written, remap, arena);
            return Some(instantiate_v5(arena, written, subst.as_slice(), 0));
        }
        let &(assoc, _) = self.ty_tables.trait_assoc_tys.get(&(of, fnv1a_str(name))).filter(|&&(_, known)| known.as_str(self.ws) == name)?;
        let krate = assoc.krate.0 as usize;
        let reader = &self.ws.readers()[krate];
        let default = reader.def_ty_for_def(assoc.index).filter(|ty| ty.is_default_assoc_ty())?;
        let remap = ParamRemap::for_def(self, krate, of.index, false, arena);
        let written = lower_v5_ty(self, krate, reader.ty_arena(), default.ty(), &remap, arena);
        let mut of_trait = InlineTyBuf::new();
        of_trait.push(fitting.self_ty);
        for &arg in fitting.args.as_slice() {
            of_trait.push(instantiate_v5(arena, arg, subst.as_slice(), 0));
        }
        Some(instantiate_v5(arena, written, of_trait.as_slice(), 0))
    }
}
