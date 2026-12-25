/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `dot_candidates` implementation for [`super::query::LiveDb`]: resolves receiver type before `.`
//! (including partial identifiers `x.pre|`, macro-argument expressions, and statements that are not finished),
//! then emits visible fields, inherent methods, concrete/bound trait methods, and blanket trait methods
//! in exact `method_res` autoderef order.

use std::collections::HashSet;
use std::path::Path;

use ridx_format::{DefKind, WorkspaceIndex};
use ridx_syntax::name_res::per_ns::{compute_vis_mod, is_descendant_or_eq};
use ridx_syntax::name_res::{CrateDefMap, CrateId, FileId, GlobalDefId, ImplTargetKey, ModuleId};
use ridx_syntax::ty_infer::lang_ops::unwrap_await_ty;
use ridx_syntax::ty_infer::{fields_in_text, InferTyArena, InferTyId, InferTyKind, LocalCstDefs};
use ridx_syntax::{NodeId, SyntaxTree};

use super::query::Cand;
use super::query_loc::resolve_def_location;
use super::query_name::place;
use super::query_postfix::PostfixFacts;
use super::query_state::{crate_now, CachedParsed, LiveEngine};
use super::v5_db::RidxV5ItemDb;
use super::v5_ty_inst::clone_reader_ty;
use super::visibility::is_visible_from;

/// What is offered after the dot in front of `byte_offset`. Where the text does not have the receiver of a dot there yet, one
/// that has is asked: with a name after the dot, or without the rest of the statement.
pub(crate) fn query_dot_candidates(
    ws: &WorkspaceIndex,
    engine: &mut LiveEngine,
    r_idx: usize,
    fid: FileId,
    canon: &Path,
    env_salt: u64,
    byte_offset: u32,
) -> (Vec<Cand>, Option<PostfixFacts>) {
    loop {
        let found = candidates_now(ws, engine, r_idx, fid, canon, env_salt, byte_offset);
        // What the receiver leads to by `Deref` can be in another crate.
        if !engine.read_asked(ws) {
            return found;
        }
    }
}

fn candidates_now(ws: &WorkspaceIndex, engine: &mut LiveEngine, r_idx: usize, fid: FileId, canon: &Path, env_salt: u64, byte_offset: u32) -> (Vec<Cand>, Option<PostfixFacts>) {
    let Some(current) = engine.parsed.clone() else { return (Vec::new(), None) };
    let Some(dot_end) = locate_dot_end(&current.src, byte_offset) else { return (Vec::new(), None) };
    let mut found = candidates_in_text(ws, engine, r_idx, fid, canon, env_salt, dot_end);
    for finished in [with_name_between_dots, without_rest_of_statement] {
        let Some(text) = finished(&current.src, dot_end as usize).filter(|_| found.is_none()) else { continue };
        engine.parsed = Some(engine.another_text(&current, text));
        found = candidates_in_text(ws, engine, r_idx, fid, canon, env_salt, dot_end);
    }
    engine.parsed = Some(current);
    found.unwrap_or_default()
}

/// What is offered after the dot that ends at the byte `dot_end` of the text asked about, when the type before it is known.
fn candidates_in_text(
    ws: &WorkspaceIndex,
    engine: &mut LiveEngine,
    r_idx: usize,
    fid: FileId,
    canon: &Path,
    env_salt: u64,
    dot_end: u32,
) -> Option<(Vec<Cand>, Option<PostfixFacts>)> {
    let probe_off = dot_end.saturating_sub(1);
    let fn_key = engine.ensure_fn_inferred(ws, r_idx, fid, env_salt, probe_off)?;
    engine.ensure_method_index(ws);

    engine.infer_ctx.table.clear();
    let recv_ty = {
        let parsed = engine.parsed.as_ref()?;
        let entry = engine.fn_cache.get(&fn_key)?;
        let raw_ty = entry.result.receiver_ty_at_dot(parsed.tree(), dot_end).or_else(|| macro_recv_at_dot(&parsed.src, &entry.result, dot_end))?;
        raw_ty.is_some().then(|| clone_reader_ty(&entry.arena, raw_ty, &mut engine.infer_ctx.table.arena))?
    };
    if !is_known(&engine.infer_ctx.table.arena, recv_ty) {
        return None;
    }

    let mut out = super::query_members::members_of(ws, engine, r_idx, fid, canon, fn_key, probe_off, recv_ty);
    let (facts, await_out) = {
        let (parsed, now) = (engine.parsed.as_ref()?, crate_now(&engine.snapshots, &engine.dirty_crates, r_idx)?);
        let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state).reading(parsed).within(now);
        let facts = super::query_postfix::postfix_facts(parsed.tree(), dot_end, &db, &engine.infer_ctx.table.arena, recv_ty, &out);
        (facts, unwrap_await_ty(&mut engine.infer_ctx.table, &db, None, recv_ty))
    };
    // A future also completes `await` and, as `await.name`, the members of its output (rust-analyzer's auto-await).
    let mut facts = facts;
    let is_future = {
        let (parsed, now) = (engine.parsed.as_ref()?, engine.active_def_map(r_idx)?);
        let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state).reading(parsed).within(now);
        implements_future(&db, &engine.infer_ctx.table.arena, recv_ty)
    };
    if is_future && await_out.is_some() && !matches!(engine.infer_ctx.table.arena.kind(await_out), InferTyKind::Unknown | InferTyKind::Alias { .. } | InferTyKind::Infer(_)) {
        if let Some(f) = facts.as_mut() {
            f.is_future = true;
        }
        let awaited = super::query_members::members_of(ws, engine, r_idx, fid, canon, fn_key, probe_off, await_out);
        out.extend(awaited.into_iter().map(|c| Cand { label: format!("await.{}", c.label), ..c }));
    }
    Some((out, facts))
}

/// The text that declares the type `def` otherwise than the index knows it, and the item there: the text asked about, or that of
/// another file with new items.
fn text_with<'t>(db: &'t RidxV5ItemDb<'_>, dm: &CrateDefMap, parsed: &'t CachedParsed, local_defs: &LocalCstDefs, def: GlobalDefId) -> Option<(&'t CachedParsed, NodeId)> {
    let here = local_defs.fn_node_for_def(def);
    let is_new = |def: GlobalDefId, file: FileId| def.is_overlay() || (dm.is_dirty_file(file) && !db.has_kept(def, file));
    if here != u32::MAX {
        let indexed = db.canonical_def(def);
        let has_fields = || db.ws.readers().get(indexed.krate.0 as usize).is_some_and(|r| r.fields_for_owner(indexed.index).next().is_some());
        return (is_new(indexed, parsed.file) || !has_fields()).then_some((parsed, NodeId(here)));
    }
    db.item_in_text(def)
}

/// Whether `ty` is a type. A reference to something unknown has the methods of all traits that are implemented for references.
fn is_known(arena: &InferTyArena, ty: InferTyId) -> bool {
    ty.is_some()
        && match arena.kind(ty) {
            InferTyKind::Unknown => false,
            InferTyKind::Ref { inner, .. } => is_known(arena, inner),
            _ => true,
        }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_step_fields(
    db: &RidxV5ItemDb<'_>,
    dm: &CrateDefMap,
    cur_krate: CrateId,
    cur_mod: ModuleId,
    canon: &Path,
    parsed: &CachedParsed,
    local_defs: &LocalCstDefs,
    arena: &InferTyArena,
    st_ty: InferTyId,
    seen: &mut HashSet<String>,
    out: &mut Vec<Cand>,
) {
    match arena.kind(st_ty) {
        InferTyKind::Tuple(r) => {
            for idx in 0..r.len {
                let lbl = idx.to_string();
                if seen.insert(lbl.clone()) {
                    out.push(Cand { label: lbl, kind: DefKind::Field, detail: None, def_location: None, from_trait: None });
                }
            }
        }
        InferTyKind::Adt { def, .. } => {
            if let Some((text, item)) = text_with(db, dm, parsed, local_defs, def) {
                let (st, tree) = (text.tree(), &dm.mod_tree);
                let file = if text.file == parsed.file { canon.to_path_buf() } else { db.src.ws_root.join(&db.src.files[text.file.0 as usize].rel_path) };
                for field in fields_in_text(st, item, db, dm.krate) {
                    let declared = tree.module_around(db, st, text.file, field.start).unwrap_or(cur_mod);
                    let within = compute_vis_mod(tree, declared, field.vis.0, field.vis.1).1;
                    if is_descendant_or_eq(tree, cur_mod, within) && seen.insert(field.name.clone()) {
                        let loc = place(&file, &text.src, &text.lines, (field.start, field.end), true);
                        out.push(Cand { label: field.name, kind: DefKind::Field, detail: None, def_location: Some(loc), from_trait: None });
                    }
                }
                return;
            }
            let cdef = db.canonical_def(def);
            let Some(rdr) = db.ws.readers().get(cdef.krate.0 as usize) else { return };
            let Some(d) = rdr.definitions().get(cdef.index as usize) else { return };
            if !matches!(DefKind::from(d.kind), DefKind::Struct | DefKind::Union) {
                return;
            }
            for fv in rdr.fields_for_owner(cdef.index) {
                if !is_visible_from(db, cur_krate, cur_mod, dm, cdef, fv.vis) {
                    continue;
                }
                let f_gid = fv.def_index.map_or(GlobalDefId::NONE, |di| GlobalDefId::new(cdef.krate, di));
                if db.is_stale(f_gid) {
                    continue;
                }
                let lbl = fv.name.trim_start_matches("r#").to_string();
                if !lbl.is_empty() && seen.insert(lbl.clone()) {
                    let loc = f_gid.is_some().then(|| resolve_def_location(db, dm, canon, parsed, Some(local_defs), f_gid)).flatten();
                    out.push(Cand { label: lbl, kind: DefKind::Field, detail: None, def_location: loc, from_trait: None });
                }
            }
        }
        _ => {}
    }
}

fn locate_dot_end(src: &str, byte_offset: u32) -> Option<u32> {
    let bytes = src.as_bytes();
    let mut i = (byte_offset as usize).min(bytes.len());
    while i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
        i -= 1;
    }
    if i >= 2 && &bytes[i - 2..i] == b"r#" {
        i -= 2;
    }
    while i > 0 && matches!(bytes[i - 1], b' ' | b'\t') {
        i -= 1;
    }
    if i == 0 || bytes[i - 1] != b'.' || (i >= 2 && bytes[i - 2] == b'.') {
        return None;
    }
    Some(i as u32)
}

fn macro_recv_at_dot(src: &str, res: &ridx_syntax::ty_infer::FnInferResult, dot_end: u32) -> Option<InferTyId> {
    let bytes = src.as_bytes();
    let mut recv_end = dot_end.checked_sub(1)? as usize;
    while recv_end > 0 && bytes[recv_end - 1].is_ascii_whitespace() {
        recv_end -= 1;
    }
    res.macro_expr_tys.iter().filter(|m| m.end == recv_end as u32 && m.ty.is_some()).max_by_key(|m| m.end.saturating_sub(m.start)).map(|m| m.ty)
}

/// `src` with a name after the dot that ends at the byte `dot_end`, where it was written in front of another one: `a..b()` is
/// a range from `a` to `b()`. What follows stays in its place.
fn with_name_between_dots(src: &str, dot_end: usize) -> Option<String> {
    let member = src.get(dot_end..)?.strip_prefix('.').filter(|member| !member.starts_with("r#"))?;
    member.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_').then(|| [&src[..dot_end], "x.", &member[1..]].concat())
}

/// `src` without what follows the dot that ends at the byte `dot_end`, up to the end of the statement.
fn without_rest_of_statement(src: &str, dot_end: usize) -> Option<String> {
    let mut text = src.as_bytes().to_vec();
    text.get_mut(dot_end..)?.iter_mut().take_while(|byte| !matches!(byte, b';' | b'}')).filter(|byte| !matches!(byte, b'\n' | b'{')).for_each(|byte| *byte = b' ');
    String::from_utf8(text).ok()
}

/// Whether `ty` (through references, `Pin` and `Box`) is `impl Future` / `dyn Future` or has a concrete impl of
/// `Future` or `IntoFuture`; blanket impls do not count, the index-side solver does not check their bounds.
fn implements_future(db: &RidxV5ItemDb<'_>, arena: &InferTyArena, ty: InferTyId) -> bool {
    use ridx_syntax::ty_infer::{TyDefDb, TyLangItem};
    let traits: Vec<GlobalDefId> = [TyLangItem::Future, TyLangItem::IntoFuture].into_iter().filter_map(|l| db.lang_item(l)).map(|d| db.canonical_def(d)).collect();
    let mut cur = ty;
    for _ in 0..6 {
        match arena.kind(cur) {
            InferTyKind::Opaque { def, .. } | InferTyKind::Dyn { principal: def, .. } if traits.contains(&db.canonical_def(def)) => return true,
            InferTyKind::Ref { inner, .. } => cur = inner,
            InferTyKind::Adt { def, args } if matches!(db.lang_item_of_def(def), Some(TyLangItem::Pin | TyLangItem::OwnedBox)) && args.len >= 1 => cur = arena.slice(args)[0],
            _ => {
                let head = canon_head(db, ridx_syntax::ty_infer::autoderef::impl_target_key_of_ty(arena, cur));
                let has_impl =
                    |&of: &GlobalDefId| !db.ty_tables.concrete_impls(&(of, head)).is_empty() || db.in_texts(true, |text| text.has_impl(of, head).then_some(())).is_some();
                return head != ImplTargetKey::Unknown && traits.iter().any(has_impl);
            }
        }
    }
    false
}

pub(super) fn canon_head(db: &RidxV5ItemDb<'_>, key: ImplTargetKey) -> ImplTargetKey {
    match key {
        ImplTargetKey::Adt(d) => ImplTargetKey::Adt(db.canonical_def(d)),
        ImplTargetKey::Dyn(d) => ImplTargetKey::Dyn(db.canonical_def(d)),
        other => other,
    }
}

pub(crate) fn deepest_node_at(st: &SyntaxTree<'_>, root: NodeId, byte_off: u32) -> NodeId {
    let b = byte_off as usize;
    let mut cur = root;
    loop {
        let Some(next) = st.children(cur).find(|&ch| {
            let r = st.range(ch);
            r.start <= b && b < r.end
        }) else {
            return cur;
        };
        cur = next;
    }
}
