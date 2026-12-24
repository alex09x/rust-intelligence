/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! How a type is written, as rustc writes it: `&Vec<u8>`, or with the paths of its items, `&alloc::vec::Vec<u8>`.

use std::fmt::Write;

use ridx_syntax::name_res::{CrateDefMap, GlobalDefId};
use ridx_syntax::ty_infer::arena::{ARRAY_LEN_PARAM_TAG, ARRAY_LEN_VAR_TAG};
use ridx_syntax::ty_infer::bounds::types_of_bound;
use ridx_syntax::ty_infer::{InferTyArena, InferTyId, InferTyKind, LocalCstDefs, TyDefDb, TyLangItem, TySliceRange};
use ridx_syntax::NodeId;

use super::parsed::CachedParsed;
use super::query_expr::lifetimes_of;
use super::query_loc::{is_trait, lookup_cst_param_name, trait_params, write_def_name};
use super::query_ty_fmt::TyReader;
use super::v5_db::RidxV5ItemDb;

pub(super) struct TyFmt<'a, A: TyReader> {
    pub db: &'a RidxV5ItemDb<'a>,
    pub dm: &'a CrateDefMap,
    pub parsed: &'a CachedParsed,
    pub local_defs: Option<&'a LocalCstDefs>,
    /// The item whose parameters the type has.
    pub item: Option<NodeId>,
    pub arena: &'a A,
    pub qualified: bool,
}

impl<A: TyReader> TyFmt<'_, A> {
    pub fn write_ty(&self, ty: InferTyId, depth: u8, out: &mut String) -> std::fmt::Result {
        if !ty.is_some() || depth > 28 {
            return out.write_str("{unknown}");
        }
        match self.arena.kind(ty) {
            InferTyKind::Unknown | InferTyKind::Infer(_) => out.write_str("{unknown}"),
            InferTyKind::Never => out.write_str("!"),
            InferTyKind::Prim(p) => out.write_str(p.name()),
            InferTyKind::Ref { is_mut, inner } => {
                out.write_str(if is_mut { "&mut " } else { "&" })?;
                self.write_ty(inner, depth + 1, out)
            }
            InferTyKind::Ptr { is_mut, inner } => {
                out.write_str(if is_mut { "*mut " } else { "*const " })?;
                self.write_ty(inner, depth + 1, out)
            }
            InferTyKind::Slice(e) => {
                out.write_char('[')?;
                self.write_ty(e, depth + 1, out)?;
                out.write_char(']')
            }
            // A constant that a type is generic over.
            InferTyKind::Array { elem: InferTyId::NEVER, len } => self.write_len(len, out),
            InferTyKind::Array { elem, len } => {
                out.write_char('[')?;
                self.write_ty(elem, depth + 1, out)?;
                out.write_str("; ")?;
                self.write_len(len, out)?;
                out.write_char(']')
            }
            InferTyKind::Tuple(r) => {
                out.write_char('(')?;
                self.write_list(self.arena.slice(r), depth + 1, out)?;
                if r.len == 1 {
                    out.write_char(',')?;
                }
                out.write_char(')')
            }
            InferTyKind::Adt { def, args } => {
                let lifetimes = lifetimes_of(self.db, self.local_defs, self.parsed.tree(), def).unwrap_or(0);
                write_def_name(self.db, self.dm, self.parsed, self.local_defs, def, self.qualified, out)?;
                let args = self.arena.slice(args);
                self.write_args(lifetimes, self.without_defaults(def, args, args), depth + 1, out)
            }
            InferTyKind::Dyn { principal, args } => {
                out.write_str("dyn ")?;
                self.write_bound(principal, self.arena.slice(args), true, depth + 1, out)
            }
            InferTyKind::Opaque { def, args } => {
                out.write_str("impl ")?;
                self.write_bound(def, self.arena.slice(args), false, depth + 1, out)
            }
            InferTyKind::Alias { trait_def, assoc_def, self_ty, args } => {
                out.write_char('<')?;
                self.write_ty(self_ty, depth + 1, out)?;
                // The arguments of the trait are in front of those of the associated type.
                let args = self.arena.slice(args);
                let (of_trait, of_assoc) = args.split_at(args.len().min(trait_params(self.db, self.local_defs, trait_def).into()));
                if trait_def.is_some() {
                    out.write_str(" as ")?;
                    write_def_name(self.db, self.dm, self.parsed, self.local_defs, trait_def, self.qualified, out)?;
                    // The first parameter of a trait is `Self`: `T: Add` is `T: Add<T>`.
                    let params = [&[self_ty], of_trait].concat();
                    self.write_args(0, self.without_defaults(trait_def, of_trait, &params), depth + 1, out)?;
                }
                out.write_str(">::")?;
                if assoc_def.is_some() {
                    write_def_name(self.db, self.dm, self.parsed, self.local_defs, assoc_def, false, out)?;
                } else {
                    out.write_str("Assoc")?;
                }
                self.write_args(0, of_assoc, depth + 1, out)
            }
            InferTyKind::FnPtr { sig } | InferTyKind::Closure { sig, .. } => {
                let is_clos = matches!(self.arena.kind(ty), InferTyKind::Closure { .. });
                out.write_str(if is_clos { "impl Fn(" } else { "fn(" })?;
                let s = self.arena.slice(sig);
                self.write_list(&s[..s.len().saturating_sub(1)], depth + 1, out)?;
                out.write_char(')')?;
                let ret = *s.last().unwrap_or(&InferTyId::UNIT);
                if ret != InferTyId::UNIT {
                    out.write_str(" -> ")?;
                    self.write_ty(ret, depth + 1, out)?;
                }
                Ok(())
            }
            InferTyKind::FnDef { def, .. } => {
                out.write_str("fn ")?;
                write_def_name(self.db, self.dm, self.parsed, self.local_defs, def, self.qualified, out)
            }
            InferTyKind::Param { idx, def } => {
                if idx == 0 && is_trait(self.db, self.dm, def) {
                    return out.write_str("Self");
                }
                if def.is_some() {
                    return write_def_name(self.db, self.dm, self.parsed, self.local_defs, def, false, out);
                }
                if let Some(name) = lookup_cst_param_name(self.parsed, self.item, idx) {
                    return out.write_str(name);
                }
                write!(out, "T{idx}")
            }
        }
    }

    fn write_len(&self, len: u64, out: &mut String) -> std::fmt::Result {
        let param = (len >> 32 == ARRAY_LEN_PARAM_TAG >> 32).then(|| lookup_cst_param_name(self.parsed, self.item, len as u16)).flatten();
        match param {
            Some(param) => out.write_str(param),
            None if len >= ARRAY_LEN_VAR_TAG => out.write_char('_'),
            None => write!(out, "{len}"),
        }
    }

    /// A trait with what a type says about it: `Iterator<Item = u8>`, `Fn(u8) -> u8`. In a `dyn` rustc sorts what is named.
    fn write_bound(&self, of: GlobalDefId, args: &[InferTyId], is_dyn: bool, depth: u8, out: &mut String) -> std::fmt::Result {
        write_def_name(self.db, self.dm, self.parsed, self.local_defs, of, self.qualified, out)?;
        let takes = args.first().map(|&takes| self.arena.kind(takes)).filter(|_| self.db.lang_item_of_def(of).is_some_and(TyLangItem::is_fn_trait));
        if let Some(InferTyKind::Tuple(takes)) = takes {
            out.write_char('(')?;
            self.write_list(self.arena.slice(takes), depth, out)?;
            out.write_char(')')?;
            return match args.get(1) {
                Some(&returns) if returns != InferTyId::UNIT => {
                    out.write_str(" -> ")?;
                    self.write_ty(returns, depth, out)
                }
                _ => Ok(()),
            };
        }
        let (of_trait, values) = args.split_at(args.len().min(trait_params(self.db, self.local_defs, of).into()));
        // The first parameter of a trait is `Self`, which the bound does not say.
        let params = [&[InferTyId::LEFT_OUT], of_trait].concat();
        let of_trait = self.without_defaults(of, of_trait, &params);
        let names = if values.is_empty() { Vec::new() } else { self.types_of_bound(of) };
        let mut named: Vec<_> = values.iter().enumerate().map(|(at, value)| (names.get(at).map(String::as_str), value)).collect();
        if is_dyn {
            named.sort_by_key(|&(name, _)| name);
        }
        let written = of_trait.iter().map(|arg| (None, arg)).chain(named).filter(|&(_, &ty)| ty != InferTyId::LEFT_OUT);
        let mut before = "<";
        for (name, &ty) in written {
            out.write_str(before)?;
            if let Some(name) = name {
                write!(out, "{name} = ")?;
            }
            self.write_ty(ty, depth, out)?;
            before = ", ";
        }
        out.write_str(if before == "<" { "" } else { ">" })
    }

    /// The names of the types that a bound by the trait `of` can have, in the order in which a type has them.
    fn types_of_bound(&self, of: GlobalDefId) -> Vec<String> {
        let known = types_of_bound(of, self.db, None);
        // Nothing but the text knows a trait that is declared in a function.
        let in_function = || self.local_defs.and_then(|defs| defs.assoc_types(of, self.parsed.tree())).unwrap_or_default();
        if known.is_empty() {
            in_function().into_iter().map(str::to_string).collect()
        } else {
            known.into_iter().map(|(_, name)| name).collect()
        }
    }

    fn write_list(&self, tys: &[InferTyId], depth: u8, out: &mut String) -> std::fmt::Result {
        for (at, &ty) in tys.iter().enumerate() {
            if at > 0 {
                out.write_str(", ")?;
            }
            self.write_ty(ty, depth, out)?;
        }
        Ok(())
    }

    /// `args`, those of `def`, without the last ones that are the defaults of their parameters. A default can name other `params`.
    fn without_defaults<'t>(&self, def: GlobalDefId, args: &'t [InferTyId], params: &[InferTyId]) -> &'t [InferTyId] {
        let mut left = args;
        while let Some((&last, before)) = left.split_last().filter(|_| self.db.may_have_default(def, left.len() as u16 - 1)) {
            let mut known = InferTyArena::default();
            let default = self.db.default_of_param(def, before.len() as u16, &mut known);
            if !default.is_some_and(|default| self.is_default(last, &known, default, params)) {
                break;
            }
            left = before;
        }
        left
    }

    /// Whether `ty` is `default`, a type of `known`, with `params` for its parameters.
    fn is_default(&self, ty: InferTyId, known: &InferTyArena, default: InferTyId, params: &[InferTyId]) -> bool {
        let all = |tys: TySliceRange, defaults: TySliceRange| {
            let (tys, defaults) = (self.arena.slice(tys), known.slice(defaults));
            tys.len() == defaults.len() && tys.iter().zip(defaults).all(|(&ty, &default)| self.is_default(ty, known, default, params))
        };
        match (self.arena.kind(ty), known.kind(default)) {
            (_, InferTyKind::Param { idx, .. }) => params.get(idx as usize) == Some(&ty),
            (InferTyKind::Adt { def: one, args }, InferTyKind::Adt { def: other, args: defaults }) => {
                self.db.canonical_def(one) == self.db.canonical_def(other) && all(args, defaults)
            }
            (InferTyKind::Tuple(parts), InferTyKind::Tuple(defaults)) => all(parts, defaults),
            (InferTyKind::Ref { is_mut: one, inner }, InferTyKind::Ref { is_mut: other, inner: default }) => one == other && self.is_default(inner, known, default, params),
            (InferTyKind::Array { elem, len: one }, InferTyKind::Array { elem: default, len: other }) => {
                one == other && one != u64::MAX && self.is_default(elem, known, default, params)
            }
            (InferTyKind::Slice(elem), InferTyKind::Slice(default)) => self.is_default(elem, known, default, params),
            (kind @ InferTyKind::Prim(_), other) => kind == other,
            (kind, InferTyKind::Never) => kind == InferTyKind::Never,
            _ => false,
        }
    }

    fn write_args(&self, lifetimes: usize, args: &[InferTyId], depth: u8, out: &mut String) -> std::fmt::Result {
        if args.is_empty() && lifetimes == 0 {
            return Ok(());
        }
        out.write_char('<')?;
        for i in 0..lifetimes + args.len() {
            if i > 0 {
                out.write_str(", ")?;
            }
            match i.checked_sub(lifetimes) {
                Some(i) => self.write_ty(args[i], depth, out)?,
                // Which one it is, is not worked out.
                None => out.write_str("'_")?,
            }
        }
        out.write_char('>')
    }
}
