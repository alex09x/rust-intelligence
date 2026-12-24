/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a path gives the type or the trait at its end, `u8` in `Vec<u8>`, and what a bound says about a type: `impl Has<u8, Made = u16>`.
//!
//! A type that only a bound tells ([`InferTyKind::Dyn`], [`InferTyKind::Opaque`]) has the arguments of the trait and behind them the
//! associated types that the bound names, each at its place in [`types_of_bound`]. [`InferTyId::LEFT_OUT`] stands for one that is
//! not named, in front of one that is.

use super::db::{TyDefDb, TyLangItem};
use super::lang_ops::InText;
use super::lower_ty::LowerTyEnv;
use super::tok_ty_scan::eval_const_uint_expr;
use super::ty::{InferTyId, InferTyKind};
use super::uf_table::InlineTyBuf;
use super::{InferTyArena, InferenceTable};
use crate::name_res::GlobalDefId;
use crate::sema_fn::norm_ident;
use crate::{NodeId, SyntaxKind as K, TokenKind as T};

/// The associated types that a bound by the trait `of` can name, each with its trait: those of `of` itself in their order, then those of
/// the traits above it.
pub fn types_of_bound(of: GlobalDefId, db: &dyn TyDefDb, text: InText<'_, '_>) -> Vec<(GlobalDefId, String)> {
    let (mut traits, mut at, mut types) = (vec![of], 0, Vec::new());
    while let Some(&of) = traits.get(at) {
        let mut names = Vec::new();
        trait_shape(of, &mut names, db, text);
        types.extend(names.into_iter().map(|name| (of, name)));
        let mut above = Vec::new();
        match text {
            Some((defs, st, names)) => defs.collect_supertraits_into(of, st, names, db, &mut above),
            None => db.trait_supertraits(of, &mut above),
        }
        above.retain(|of| !traits.contains(of));
        traits.append(&mut above);
        at += 1;
    }
    types
}

/// How many types and constants the trait `of` is generic over. Adds the names of its own associated types to `names`.
fn trait_shape(of: GlobalDefId, names: &mut Vec<String>, db: &dyn TyDefDb, text: InText<'_, '_>) -> usize {
    let here = text.and_then(|(defs, st, _)| defs.trait_params(of).zip(defs.assoc_types(of, st)));
    let Some((params, own)) = here else { return db.trait_shape(of, names).into() };
    names.extend(own.into_iter().map(str::to_string));
    params.into()
}

/// Adds the types that a bound by the trait `of` names to `args`, the arguments of the trait.
pub fn add_named(of: GlobalDefId, args: &mut InlineTyBuf, named: &[(&str, InferTyId)], db: &dyn TyDefDb, text: InText<'_, '_>) {
    if named.is_empty() {
        return;
    }
    let is_fn = db.lang_item_of_def(of).is_some_and(TyLangItem::is_fn_trait);
    let types = if is_fn { Vec::new() } else { types_of_bound(of, db, text) };
    let places: Option<Vec<usize>> = named.iter().map(|&(name, _)| types.iter().position(|(_, known)| known == name)).collect();
    // What `Fn(u8) -> u8` returns, and the types of a trait that is not known, come as they are written.
    let Some(places) = places else { return named.iter().for_each(|&(_, ty)| args.push(ty)) };
    let params = trait_shape(of, &mut Vec::new(), db, text);
    (args.as_slice().len()..params).for_each(|_| args.push(InferTyId::LEFT_OUT));
    for at in 0..=places.iter().copied().max().unwrap_or(0) {
        args.push(places.iter().position(|&place| place == at).map_or(InferTyId::LEFT_OUT, |found| named[found].1));
    }
}

/// What the bound that tells the type `ty` says the associated type `name` is, the one of a trait that `is_it` holds for.
pub fn named_in_bound(ty: InferTyId, name: &str, is_it: impl Fn(GlobalDefId) -> bool, arena: &InferTyArena, db: &dyn TyDefDb, text: InText<'_, '_>) -> Option<InferTyId> {
    let (InferTyKind::Opaque { def, args } | InferTyKind::Dyn { principal: def, args }) = arena.kind(ty) else { return None };
    let at = types_of_bound(def, db, text).iter().position(|(of, known)| known == name && is_it(*of))?;
    let found = arena.slice(args).get(trait_shape(def, &mut Vec::new(), db, text) + at).copied()?;
    (found != InferTyId::LEFT_OUT).then_some(found)
}

/// The same for the `Item` of an iterator and the `Output` of a future. `impl Iterator<Item = u8>` is `IntoIterator` too.
pub(super) fn item_of_bound(ty: InferTyId, item: TyLangItem, arena: &InferTyArena, db: &dyn TyDefDb, text: InText<'_, '_>) -> Option<InferTyId> {
    use TyLangItem::{Future, IntoFuture, IntoIterator, Iterator};
    let (of, name) = item.assoc_ty()?;
    let is_it = |def| match db.lang_item_of_def(def) {
        Some(Iterator | IntoIterator) => matches!(of, Iterator | IntoIterator),
        Some(Future | IntoFuture) => matches!(of, Future | IntoFuture),
        _ => false,
    };
    named_in_bound(ty, name, is_it, arena, db, text).or_else(|| {
        let (InferTyKind::Opaque { def, args } | InferTyKind::Dyn { principal: def, args }) = arena.kind(ty) else { return None };
        // Where the types of the trait are not known, it is what the bound names last.
        arena.slice(args).last().copied().filter(|_| is_it(def) && types_of_bound(def, db, text).is_empty())
    })
}

impl<'s> LowerTyEnv<'_, 's> {
    /// The associated types that the last part `seg` of a path names: `Item = u8` in `Iterator<Item = u8>`.
    pub(super) fn named_types(&self, table: &mut InferenceTable, seg: NodeId, depth: u8) -> Vec<(&'s str, InferTyId)> {
        let args = self.st.child(seg, K::GenericArgList).into_iter().flat_map(|args| self.st.children(args));
        let named = args.filter(|&arg| self.st.kind(arg) == K::AssocTypeArg && self.st.own_tokens(arg).any(|(_, token)| token.kind == T::Eq));
        let of = |arg| {
            let ty = self.st.children(arg).find(|&part| self.st.kind(part).is_type() || self.st.kind(part) == K::MacroCall)?;
            Some((norm_ident(self.st.text(self.st.child(arg, K::Name)?)), self.lower_cst_ty_rec(table, ty, depth)))
        };
        named.filter_map(of).collect()
    }

    pub(super) fn collect_segment_args(&self, table: &mut InferenceTable, seg: NodeId, out: &mut InlineTyBuf, depth: u8) {
        if let Some(gal) = self.st.child(seg, K::GenericArgList) {
            for ga in self.st.children(gal) {
                match self.st.kind(ga) {
                    K::TypeArg => {
                        if let Some(tn) = self.st.children(ga).find(|&c| self.st.kind(c).is_type() || self.st.kind(c) == K::MacroCall) {
                            out.push(self.lower_cst_ty_rec(table, tn, depth));
                        }
                    }
                    K::ConstArg => {
                        let val = eval_const_uint_expr(self.st, ga).unwrap_or(u64::MAX);
                        out.push(table.arena.mk_array(InferTyId::NEVER, val));
                    }
                    _ => {}
                }
            }
            return;
        }
        // Parenthesized `Fn(A, B) -> R` trait sugar -> `[Tuple([A, B]), R]`.
        let paren_or_tup = self.st.children(seg).find(|&c| matches!(self.st.kind(c), K::TupleType | K::ParenType));
        if let Some(pt) = paren_or_tup {
            let mut fn_ins = InlineTyBuf::new();
            for ch in self.st.children(pt).filter(|&c| self.st.kind(c).is_type()) {
                fn_ins.push(self.lower_cst_ty_rec(table, ch, depth));
            }
            let tup = table.arena.mk_tuple(fn_ins.as_slice());
            let ret = self
                .st
                .child(seg, K::RetType)
                .and_then(|rt| self.st.children(rt).find(|&c| self.st.kind(c).is_type()))
                .map_or(InferTyId::UNIT, |c| self.lower_cst_ty_rec(table, c, depth));
            out.push(tup);
            out.push(ret);
        }
    }
}
