/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the types say about one expression of a function and about a method called in it, for an edit that moves the expression.

use std::ops::Range;
use std::path::{Path, PathBuf};

use ridx_format::{GenericArgView, TyKindView, WorkspaceIndex};
use ridx_syntax::name_res::{CrateDefMap, FileId, GlobalDefId, LocalItemId, PrimTy};
use ridx_syntax::ty_infer::{InferTyArena, InferTyId, InferTyKind, InferenceTable, LocalCstDefs, TyDefDb, TyLangItem};
use ridx_syntax::{token_at, NodeId, SyntaxKind as K, SyntaxTree, TokenKind as T};

use super::query::{LiveDb, LiveTy};
use super::query_cursor::ty_contains_placeholder;
use super::query_infer::CachedFnInfer;
use super::query_name::{declared, NameTarget};
use super::query_state::{CachedParsed, LiveEngine};
use super::query_ty_fmt::build_live_ty;
use super::v5_db::RidxV5ItemDb;
use super::v5_ty_inst::{clone_reader_ty, instantiate_v5};
use crate::overlay::OverlayManager;

/// How a method takes what it is called on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    Value,
    Shared,
    Mut,
}

/// What a call of a method does with what it is called on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Method {
    pub takes: Takes,
    /// What it returns may hold a reference into it.
    pub is_lending: bool,
    /// It returns `()`: it is called for what it does.
    pub returns_nothing: bool,
}

/// The type of an expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExprType {
    /// As hover shows it.
    pub display: String,
    /// Reading a value of the type leaves it where it was. `false` also for one that is not known to be so.
    pub is_copy: bool,
    /// A value of the type can hold a reference.
    pub may_borrow: bool,
}

/// A function and its types, where something in it is asked about.
struct Body<'a> {
    db: RidxV5ItemDb<'a>,
    dm: &'a CrateDefMap,
    parsed: &'a CachedParsed,
    entry: &'a CachedFnInfer,
    canon: &'a Path,
    at: u32,
}

impl Body<'_> {
    /// The type of the expression that takes the bytes `expr`, when all of it is known.
    fn type_of(&self, expr: &Range<usize>) -> Option<InferTyId> {
        let (st, types) = (self.parsed.tree(), &self.entry.result);
        let in_tree = types.expr_tys.iter().filter(|&&(node, _)| st.range(node) == *expr).map(|&(_, ty)| ty);
        let in_macros = types.macro_expr_tys.iter().filter(|m| (m.start as usize, m.end as usize) == (expr.start, expr.end)).map(|m| m.ty);
        in_tree.chain(in_macros).find(|&ty| ty.is_some() && !ty_contains_placeholder(&self.entry.arena, ty, 0))
    }

    /// The field or method whose name starts at the byte asked about.
    fn member(&self) -> Option<GlobalDefId> {
        self.entry.result.dot_refs.iter().find(|d| d.start == self.at && d.def.is_some()).map(|d| d.def)
    }

    /// The function that a path stands for whose last name starts at the byte asked about: `Reader::open`.
    fn function(&self) -> Option<GlobalDefId> {
        let (st, types) = (self.parsed.tree(), &self.entry.result);
        let is_last = |path: NodeId| st.children(path).filter(|&part| st.kind(part) == K::PathSegment).last().is_some_and(|last| st.range(last).start as u32 == self.at);
        let in_tree = types.expr_tys.iter().filter(|&&(node, _)| st.kind(node) == K::PathExpr && st.child(node, K::Path).is_some_and(is_last)).map(|&(_, ty)| ty);
        let end = st.tokens.get(token_at(&st.tokens, self.at)?)?.end;
        let in_macros = types.macro_expr_tys.iter().filter(|m| m.kind == K::PathExpr && m.end == end).map(|m| m.ty);
        in_tree.chain(in_macros).find_map(|ty| match self.entry.arena.kind(ty) {
            InferTyKind::FnDef { def, .. } => Some(def),
            _ => None,
        })
    }

    fn target(&self, def: GlobalDefId) -> Option<NameTarget> {
        declared(&self.db, self.dm, self.canon, self.parsed, self.parsed.tree(), def, LocalItemId::NONE)
    }

    fn shown(&self, arena: &InferTyArena, ty: InferTyId) -> String {
        // The types of the function are in another arena.
        build_live_ty(&self.db, self.dm, self.canon, self.parsed, Some(&self.entry.local_defs), None, self.at, Some(self.entry.fn_node), arena, ty).display
    }
}

impl LiveEngine {
    /// The type of the expression that takes the bytes `expr` of the file read last. Its unit `r_idx` has the map number `items`.
    pub(super) fn type_of_expr(&mut self, ws: &WorkspaceIndex, r_idx: usize, (fid, canon): (FileId, &Path), items: u64, expr: &Range<u32>) -> Option<LiveTy> {
        let key = self.ensure_fn_inferred(ws, r_idx, fid, items, expr.start)?;
        let (parsed, entry, now) = (self.parsed.as_ref()?, self.fn_cache.get(&key)?, self.active_def_map(r_idx)?);
        let (db, (_, _, dm)) = (RidxV5ItemDb::view(ws, &self.src, &self.state).reading(parsed).within(now), now);
        let body = Body { db, dm, parsed, entry, canon, at: expr.start };
        let ty = body.type_of(&(expr.start as usize..expr.end as usize))?;
        Some(build_live_ty(&body.db, dm, canon, parsed, Some(&entry.local_defs), Some(&entry.result), expr.start, Some(entry.fn_node), &entry.arena, ty))
    }
}

impl LiveDb {
    /// What `answer` finds in the function around the byte `at` of `file`.
    fn in_body<R>(
        &mut self,
        ws: &WorkspaceIndex,
        file: &Path,
        at: usize,
        overlays: Option<&OverlayManager>,
        answer: impl FnOnce(&Body<'_>, &mut InferenceTable) -> Option<R>,
    ) -> Option<R> {
        let at = u32::try_from(at).ok()?;
        let unit = self.activate(ws, file, at, overlays)?;
        self.in_body_of(ws, &unit, at, answer)
    }

    /// The same for the file and the unit that were asked about last.
    fn in_body_of<R>(
        &mut self,
        ws: &WorkspaceIndex,
        (r_idx, fid, canon): &(usize, FileId, PathBuf),
        at: u32,
        answer: impl FnOnce(&Body<'_>, &mut InferenceTable) -> Option<R>,
    ) -> Option<R> {
        let (r_idx, fid) = (*r_idx, *fid);
        let engine = self.engine.as_mut()?;
        let items = engine.dirty_crates.get(&r_idx).map_or(0, |krate| krate.number);
        let key = engine.ensure_fn_inferred(ws, r_idx, fid, items, at)?;
        let mut table = std::mem::take(&mut engine.infer_ctx.table);
        table.clear();
        let known = engine.parsed.as_ref().zip(engine.fn_cache.get(&key)).zip(engine.active_def_map(r_idx));
        let found = known.and_then(|((parsed, entry), now)| {
            let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state).reading(parsed).within(now);
            answer(&Body { db, dm: now.2, parsed, entry, canon, at }, &mut table)
        });
        engine.infer_ctx.table = table;
        found
    }

    /// The type of the expression that takes the bytes `expr` of `file`, also of one that is an argument of a macro.
    pub fn expr_type(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, expr: Range<usize>, overlays: Option<&OverlayManager>) -> Option<ExprType> {
        self.in_body(ws, file.as_ref(), expr.start, overlays, |body, table| {
            let ty = clone_reader_ty(&body.entry.arena, body.type_of(&expr)?, &mut table.arena);
            let owner = body.entry.local_defs.fn_def_for_node(body.entry.fn_node);
            let may_borrow = may_borrow(&body.db, &body.entry.local_defs, body.parsed.tree(), &table.arena, ty);
            Some(ExprType { display: body.shown(&table.arena, ty), is_copy: is_copy(&body.db, owner, table, ty), may_borrow })
        })
    }

    /// The types that the function named by the bytes `callee` of `file` takes in the call there, as [`ExprType::display`] has them,
    /// each when it is a type parameter or a reference to one: what stands for that depends on the place of the call. Nothing for a
    /// function without type parameters.
    pub fn parameters(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, callee: Range<usize>, overlays: Option<&OverlayManager>) -> Option<Vec<Option<String>>> {
        self.in_body(ws, file.as_ref(), callee.start, overlays, |body, table| {
            let ty = clone_reader_ty(&body.entry.arena, body.type_of(&callee)?, &mut table.arena);
            let InferTyKind::FnDef { def, args } = table.arena.kind(ty) else { return Some(Vec::new()) };
            let (args, mut inputs) = (table.arena.slice(args).to_vec(), Vec::new());
            if args.is_empty() {
                return Some(Vec::new());
            }
            let (st, names, defs, db) = (body.parsed.tree(), &body.entry.file_res, &body.entry.local_defs, &body.db);
            let of_function = |table: &mut InferenceTable, inputs: &mut Vec<InferTyId>| {
                let of_text = defs.fn_sig(def, st, names, db, table, inputs).or_else(|| defs.ctor_tuple_fields(def, st, names, db, table, inputs).map(|n| (n, InferTyId::UNKNOWN)));
                of_text.or_else(|| db.fn_sig(def, &mut table.arena, inputs)).map(|_| ()).or_else(|| db.ctor_tuple_fields(def, &mut table.arena, inputs).map(|_| ()))
            };
            of_function(table, &mut inputs)?;
            let is_param = |arena: &InferTyArena, ty| matches!(arena.kind(ty), InferTyKind::Param { .. });
            let taken = inputs.into_iter().map(|ty| {
                let is_free = match table.arena.kind(ty) {
                    InferTyKind::Ref { inner, .. } | InferTyKind::Ptr { inner, .. } => is_param(&table.arena, inner),
                    _ => is_param(&table.arena, ty),
                };
                let ty = instantiate_v5(&mut table.arena, ty, &args, 0);
                is_free.then(|| body.shown(&table.arena, ty))
            });
            Some(taken.collect())
        })
    }

    /// What the field or method stands for whose name starts at the byte `name` of `file`, by the type of what is before the dot.
    pub fn member_target(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, name: usize, overlays: Option<&OverlayManager>) -> Option<NameTarget> {
        self.in_body(ws, file.as_ref(), name, overlays, |body, _| body.target(body.member()?))
    }

    /// `found` for the names at the bytes `names` of the file that was asked about last. For the last name of a path like `Reader::open`,
    /// where name resolution does not tell it, the function that the types say.
    pub(super) fn with_functions_of_types(
        &mut self,
        ws: &WorkspaceIndex,
        unit: &(usize, FileId, PathBuf),
        names: &[u32],
        found: Vec<Option<NameTarget>>,
    ) -> Vec<Option<NameTarget>> {
        let Some(parsed) = self.engine.as_ref().and_then(|engine| engine.parsed.clone()) else { return found };
        let tokens = &parsed.tree().tokens;
        let mut by_type = |name: u32| {
            let at = token_at(tokens, name)?;
            let mut before = tokens[..at].iter().rev().filter(|token| !token.is_trivia());
            if !(0..2).all(|_| before.next().is_some_and(|token| token.kind == T::Colon)) {
                return None;
            }
            self.in_body_of(ws, unit, tokens[at].start, |body, _| body.target(body.function()?))
        };
        found.into_iter().zip(names).map(|(found, &name)| found.or_else(|| by_type(name))).collect()
    }

    /// The method whose name starts at the byte `name` of `file`, as it is called there.
    pub fn method(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, name: usize, overlays: Option<&OverlayManager>) -> Option<Method> {
        self.in_body(ws, file.as_ref(), name, overlays, |body, table| {
            let method = body.member()?;
            let (st, defs, mut inputs) = (body.parsed.tree(), &body.entry.local_defs, Vec::new());
            let of_text = defs.fn_sig(method, st, &body.entry.file_res, &body.db, table, &mut inputs);
            let (_, returned) = of_text.or_else(|| body.db.fn_sig(method, &mut table.arena, &mut inputs))?;
            let takes = match table.arena.kind(*inputs.first()?) {
                InferTyKind::Ref { is_mut: true, .. } => Takes::Mut,
                InferTyKind::Ref { .. } => Takes::Shared,
                _ => Takes::Value,
            };
            let is_lending = takes != Takes::Value && may_borrow(&body.db, defs, st, &table.arena, returned);
            Some(Method { takes, is_lending, returns_nothing: returned == InferTyId::UNIT })
        })
    }
}

/// Whether a value of type `ty` can hold a reference, by what it is made of and by the lifetimes of the types.
fn may_borrow(db: &RidxV5ItemDb<'_>, local_defs: &LocalCstDefs, st: &SyntaxTree<'_>, arena: &InferTyArena, ty: InferTyId) -> bool {
    let any = |parts| arena.slice(parts).iter().any(|&part| may_borrow(db, local_defs, st, arena, part));
    match arena.kind(ty) {
        InferTyKind::Never | InferTyKind::Prim(_) | InferTyKind::Ptr { .. } | InferTyKind::FnPtr { .. } | InferTyKind::FnDef { .. } => false,
        // What stands for a type outside of the function was chosen before anything in it was made.
        InferTyKind::Param { .. } | InferTyKind::Alias { .. } => false,
        InferTyKind::Tuple(parts) => any(parts),
        InferTyKind::Slice(inner) | InferTyKind::Array { elem: inner, .. } => may_borrow(db, local_defs, st, arena, inner),
        InferTyKind::Adt { def, args } => lifetimes_of(db, Some(local_defs), st, def) != Some(0) || any(args),
        _ => true,
    }
}

/// How many lifetimes the type `def` is generic over, when that is known. `st` is the text that `local_defs` was read from.
pub(super) fn lifetimes_of(db: &RidxV5ItemDb<'_>, local_defs: Option<&LocalCstDefs>, st: &SyntaxTree<'_>, def: GlobalDefId) -> Option<usize> {
    let here = local_defs.map(|defs| defs.fn_node_for_def(def)).filter(|&node| node != u32::MAX).map(|node| (st, NodeId(node)));
    if let Some((st, item)) = here.or_else(|| db.item_in_text(def).map(|(text, item)| (text.tree(), item))) {
        let generics = st.child(item, K::GenericParamList);
        return Some(generics.map_or(0, |generics| st.children(generics).filter(|&param| st.kind(param) == K::LifetimeParam).count()));
    }
    let def = db.canonical_def(def);
    let reader = db.ws.readers().get(def.krate.0 as usize)?;
    match reader.ty_arena().kind(reader.def_ty_for_def(def.index)?.ty()) {
        TyKindView::Adt { args, .. } => Some(args.filter(|arg| matches!(arg, GenericArgView::Lifetime(_))).count()),
        _ => None,
    }
}

/// Whether the parameter `idx` of the function `owner`, or of the item around it, has a bound that makes it `Copy`.
fn is_copy_param(db: &RidxV5ItemDb<'_>, owner: GlobalDefId, idx: u16) -> bool {
    let Some(copy) = db.lang_item(TyLangItem::Copy).map(|copy| db.canonical_def(copy)) else { return false };
    let mut bounds = Vec::new();
    db.param_trait_bounds(owner, idx, &mut bounds);
    bounds.iter().map(|&bound| db.canonical_def(bound)).any(|bound| {
        let mut above = Vec::new();
        TyDefDb::trait_supertraits(db, bound, &mut above);
        bound == copy || above.into_iter().any(|above| db.canonical_def(above) == copy)
    })
}

/// Whether the parameters of `owner` that `ty` is made of, other than behind a `&`, are `Copy`.
fn has_copy_params(db: &RidxV5ItemDb<'_>, owner: GlobalDefId, arena: &InferTyArena, ty: InferTyId) -> bool {
    match arena.kind(ty) {
        InferTyKind::Param { idx, .. } => is_copy_param(db, owner, idx),
        InferTyKind::Alias { .. } => false,
        InferTyKind::Adt { args, .. } | InferTyKind::Tuple(args) => arena.slice(args).iter().all(|&arg| has_copy_params(db, owner, arena, arg)),
        InferTyKind::Slice(inner) | InferTyKind::Array { elem: inner, .. } => has_copy_params(db, owner, arena, inner),
        _ => true,
    }
}

fn is_copy(db: &RidxV5ItemDb<'_>, owner: GlobalDefId, table: &mut InferenceTable, ty: InferTyId) -> bool {
    match table.arena.kind(ty) {
        InferTyKind::Param { idx, .. } => is_copy_param(db, owner, idx),
        InferTyKind::Prim(prim) => prim != PrimTy::Str,
        InferTyKind::Ref { is_mut, .. } => !is_mut,
        InferTyKind::Ptr { .. } | InferTyKind::FnPtr { .. } | InferTyKind::FnDef { .. } => true,
        InferTyKind::Array { elem, .. } => is_copy(db, owner, table, elem),
        InferTyKind::Tuple(parts) => {
            let parts = table.arena.slice(parts).to_vec();
            parts.into_iter().all(|part| is_copy(db, owner, table, part))
        }
        InferTyKind::Adt { args, .. } => {
            // The solver takes a parameter to have any bound that is asked for.
            let is_known = table.arena.slice(args).iter().all(|&arg| has_copy_params(db, owner, &table.arena, arg));
            is_known && db.lang_item(TyLangItem::Copy).is_some_and(|copy| db.solve_trait_obligation(copy, ty, &[], &mut table.arena, &mut table.vars))
        }
        _ => false,
    }
}
