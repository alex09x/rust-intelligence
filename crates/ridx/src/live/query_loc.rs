/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Definition location resolution, item name/signature formatting,
//! and overlay text / enclosing-function helpers for [`super::query::LiveDb`].

use std::collections::HashMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use ridx_format::{item_path, join_resolving_overlap, DefKind};
use ridx_syntax::name_res::{CrateDefMap, CrateId, GlobalDefId, ItemDb, ItemKind as IK};
use ridx_syntax::ty_infer::{LocalCstDefs, TyDefDb};
use ridx_syntax::{NodeId, SyntaxKind as K};

use crate::overlay::OverlayManager;

use super::parsed::CachedParsed;
use super::query::LiveLocation;
use super::query_name::{item_numbered, place_of_number};
use super::v5_db::{RidxV5ItemDb, CRATE_ROOT_DEF_IDX, IMPL_SYNTH_BIT, PROC_MACRO_SYNTH_BIT, TY_DEF_SYNTH_BIT};

pub(crate) fn write_def_name(
    db: &RidxV5ItemDb<'_>,
    dm: &CrateDefMap,
    parsed: &CachedParsed,
    local_defs: Option<&LocalCstDefs>,
    raw_def: GlobalDefId,
    qualified: bool,
    out: &mut String,
) -> std::fmt::Result {
    if raw_def.krate == CrateId::LOCAL_OVERLAY {
        if let Some(ld) = local_defs {
            let nraw = ld.fn_node_for_def(raw_def);
            if nraw != u32::MAX {
                let st = parsed.tree();
                if let Some(nn) = st.child(NodeId(nraw), K::Name) {
                    return out.write_str(st.text(nn).trim_start_matches("r#"));
                }
            }
        }
        let of_member = || dm.local_impls.assoc_items.iter().find(|member| member.def == raw_def).map(|member| dm.local_impls.assoc_name(member));
        return out.write_str(item_numbered(dm, raw_def).map(|item| dm.item_name(item.id)).or_else(of_member).unwrap_or("{local}"));
    }
    let def = db.canonical_def(raw_def);
    let r_idx = def.krate.0 as usize;
    if let Some(rdr) = db.ws.readers().get(r_idx) {
        if (def.index & TY_DEF_SYNTH_BIT) != 0 && (def.index & 0x4000_0000) == 0 {
            let td_idx = def.index & !TY_DEF_SYNTH_BIT;
            if let Some(td) = rdr.ty_arena().def(ridx_format::TyDefId(td_idx)) {
                let s = if qualified { td.path } else { td.path.rsplit("::").next().unwrap_or(td.path) };
                return out.write_str(s.trim_start_matches("r#"));
            }
        }
        if let Some(d) = rdr.definitions().get(def.index as usize) {
            if qualified {
                return out.write_str(&item_path::full(rdr.get_str(d.path_offset()), &db.metas[r_idx].crate_name));
            }
            return out.write_str(rdr.get_str(d.name_offset()).trim_start_matches("r#"));
        }
    }
    if let Some(&anm) = db.ty_tables.assoc_ty_names.get(&def) {
        return out.write_str(anm.as_str(db.ws));
    }
    out.write_str("{unknown}")
}

pub(crate) fn def_signature_detail(db: &RidxV5ItemDb<'_>, parsed: &CachedParsed, local_defs: Option<&LocalCstDefs>, raw_def: GlobalDefId) -> Option<String> {
    let here = || local_defs.map(|defs| defs.fn_node_for_def(raw_def)).filter(|&node| node != u32::MAX).map(|node| (parsed, NodeId(node)));
    let in_text = if raw_def.krate == CrateId::LOCAL_OVERLAY { here() } else { None };
    if let Some((text, item)) = in_text.or_else(|| db.item_in_text(raw_def)) {
        let (st, whole) = (text.tree(), text.tree().range(item));
        let end = st.child(item, K::BlockExpr).map_or(whole.end, |body| st.range(body).start);
        return text.src.get(whole.start..end).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    }
    let def = db.canonical_def(raw_def);
    let rdr = db.ws.readers().get(def.krate.0 as usize)?;
    let d = rdr.definitions().get(def.index as usize)?;
    let sig = rdr.get_str(d.sig_offset());
    (!sig.is_empty()).then(|| sig.to_string())
}

/// The name of the parameter `idx` of `item`: a function or type of an `impl` or a trait has those of that in front of its own.
pub(crate) fn lookup_cst_param_name(parsed: &CachedParsed, item: Option<NodeId>, idx: u16) -> Option<&str> {
    let (item, st) = (item?, parsed.tree());
    let list = st.parent(item).filter(|&list| st.kind(list) == K::ItemList);
    let outer = list.and_then(|list| st.parent(list)).filter(|&owner| matches!(st.kind(owner), K::Impl | K::Trait));
    let mut left = idx;
    for owner in outer.into_iter().chain([item]) {
        if st.kind(owner) == K::Trait {
            if left == 0 {
                return Some("Self");
            }
            left -= 1;
        }
        let list = st.child(owner, K::GenericParamList).into_iter().flat_map(|list| st.children(list));
        for param in list.filter(|&param| matches!(st.kind(param), K::TypeParam | K::ConstParam)) {
            if left == 0 {
                return parsed.src.get(st.range(st.child(param, K::Name)?)).map(|name| name.trim_start_matches("r#"));
            }
            left -= 1;
        }
    }
    None
}

/// Whether `def` is a trait: what a trait is generic over first is `Self`.
pub(crate) fn is_trait(db: &RidxV5ItemDb<'_>, dm: &CrateDefMap, raw_def: GlobalDefId) -> bool {
    if raw_def.krate == CrateId::LOCAL_OVERLAY {
        return item_numbered(dm, raw_def).is_some_and(|item| item.kind == IK::Trait);
    }
    let def = db.canonical_def(raw_def);
    let entry = db.ws.readers().get(def.krate.0 as usize).and_then(|reader| reader.definitions().get(def.index as usize));
    entry.is_some_and(|entry| DefKind::from(entry.kind) == DefKind::Trait)
}

/// How many types and constants the trait `def` is generic over, its `Self` not among them.
pub(crate) fn trait_params(db: &RidxV5ItemDb<'_>, local_defs: Option<&LocalCstDefs>, def: GlobalDefId) -> u16 {
    let in_text = local_defs.and_then(|defs| defs.trait_params(def)).or_else(|| db.text_of(def)?.1.defs().trait_params(def));
    in_text.or_else(|| db.ty_tables.trait_non_lt_gc.get(&db.canonical_def(def)).copied()).unwrap_or(0)
}

/// The names of the associated types of the trait `def`, in the order in which `impl Trait<Name = …>` has them: of one without any those of
/// the traits above it.
pub(crate) fn assoc_types(db: &RidxV5ItemDb<'_>, parsed: &CachedParsed, local_defs: Option<&LocalCstDefs>, def: GlobalDefId) -> Vec<String> {
    let own = |def: GlobalDefId| {
        let here = local_defs.and_then(|defs| defs.assoc_types(def, parsed.tree()));
        let in_text = here.or_else(|| db.text_of(def).and_then(|(text, declared)| declared.defs().assoc_types(def, text.parsed.tree())));
        in_text.map(|names| names.into_iter().map(str::to_string).collect()).unwrap_or_else(|| {
            let mut members = Vec::new();
            ItemDb::assoc_items(db, db.canonical_def(def), &mut members);
            members.iter().filter(|member| member.kind == IK::AssocTy).map(|member| member.name.to_string()).collect::<Vec<_>>()
        })
    };
    let names = own(def);
    if !names.is_empty() {
        return names;
    }
    let mut above = Vec::new();
    TyDefDb::trait_supertraits(db, def, &mut above);
    above.into_iter().flat_map(own).collect()
}

pub(crate) use super::query_defs::collect_ty_def_locs;

pub(crate) fn resolve_def_location(
    db: &RidxV5ItemDb<'_>,
    dm: &CrateDefMap,
    active_canon: &Path,
    parsed: &CachedParsed,
    local_defs: Option<&LocalCstDefs>,
    raw_def: GlobalDefId,
) -> Option<LiveLocation> {
    if raw_def.krate == CrateId::LOCAL_OVERLAY {
        let src_path = |fid: u32| db.src.files.get(fid as usize).map(|cf| db.src.ws_root.join(&cf.rel_path));
        if let Some(ld) = local_defs {
            let nraw = ld.fn_node_for_def(raw_def);
            if nraw != u32::MAX {
                let st = parsed.tree();
                let target_n = st.child(NodeId(nraw), K::Name).unwrap_or(NodeId(nraw));
                let r = st.range(target_n);
                let (sl, sc) = parsed.lines.to_line_col(&parsed.src, r.start as u32);
                let (el, ec) = parsed.lines.to_line_col(&parsed.src, r.end as u32);
                return Some(LiveLocation {
                    file: src_path(parsed.file.0).unwrap_or_else(|| active_canon.to_path_buf()),
                    line: sl,
                    col: sc,
                    end_line: el,
                    end_col: ec,
                    live: true,
                });
            }
        }
        return place_of_number(db, dm, raw_def);
    }
    let def = db.canonical_def(raw_def);
    if !def.is_some() || matches!(def.index, CRATE_ROOT_DEF_IDX) || (def.index & (IMPL_SYNTH_BIT | PROC_MACRO_SYNTH_BIT)) != 0 {
        return None;
    }
    if (def.index & TY_DEF_SYNTH_BIT) != 0 {
        return resolve_synth_ty_def_location(db, def);
    }
    let r_idx = def.krate.0 as usize;
    let rdr = db.ws.readers().get(r_idx)?;
    let d = rdr.definitions().get(def.index as usize)?;
    let sp = d.span();
    if sp.start_line() == 0 {
        return None;
    }
    let raw_file = rdr.get_file(sp.file_id());
    if raw_file.is_empty() {
        return None;
    }
    let rel = Path::new(raw_file);
    let file = if rel.is_absolute() {
        rel.to_path_buf()
    } else {
        let root = if db.metas[r_idx].is_dependency { db.metas[r_idx].source_root.as_deref() } else { db.metas[r_idx].source_root.as_deref().or(Some(db.src.ws_root.as_path())) };
        root.map_or_else(|| rel.to_path_buf(), |r| join_resolving_overlap(r, rel))
    };
    Some(LiveLocation { file, line: sp.start_line(), col: sp.start_col(), end_line: sp.end_line(), end_col: sp.end_col(), live: false })
}

fn resolve_synth_ty_def_location(db: &RidxV5ItemDb<'_>, def: GlobalDefId) -> Option<LiveLocation> {
    if (def.index & 0x4000_0000) != 0 {
        return None;
    }
    if let Ok(cache) = db.ty_tables.synth_def_locs.lock() {
        if let Some(cached) = cache.get(&def) {
            return cached.clone();
        }
    }
    let found = find_synth_ty_def_on_disk(db, def);
    if let Ok(mut cache) = db.ty_tables.synth_def_locs.lock() {
        cache.insert(def, found.clone());
    }
    found
}

fn find_synth_ty_def_on_disk(db: &RidxV5ItemDb<'_>, def: GlobalDefId) -> Option<LiveLocation> {
    let r_idx = def.krate.0 as usize;
    let rdr = db.ws.readers().get(r_idx)?;
    let td = rdr.ty_arena().def(ridx_format::TyDefId(def.index & !TY_DEF_SYNTH_BIT))?;
    let root = if db.metas[r_idx].is_dependency { db.metas[r_idx].source_root.as_deref()? } else { db.metas[r_idx].source_root.as_deref().unwrap_or(db.src.ws_root.as_path()) };
    let rel_path = item_path::to_root(td.path, &db.metas[r_idx].crate_name);
    let (mod_rel, raw_item) = rel_path.rsplit_once("::").unwrap_or(("", rel_path));
    let item = raw_item.trim_start_matches("r#");
    if item.is_empty() {
        return None;
    }
    let src_dir = (0..rdr.header().files_count)
        .map(|fid| rdr.get_file(fid))
        .find(|f| f.ends_with("/lib.rs") || f.ends_with("\\lib.rs") || *f == "src/lib.rs" || *f == "lib.rs")
        .and_then(|f| Path::new(f).parent())
        .map(|p| join_resolving_overlap(root, p))
        .unwrap_or_else(|| root.join("src"));
    let mod_slash = mod_rel.replace("::", "/").replace("r#", "");
    let mut cands = Vec::with_capacity(5);
    if mod_slash.is_empty() {
        cands.push(src_dir.join("lib.rs"));
    } else {
        cands.push(src_dir.join(format!("{mod_slash}.rs")));
        cands.push(src_dir.join(&mod_slash).join("mod.rs"));
        if let Some((parent_mod, _)) = mod_slash.rsplit_once('/') {
            cands.push(src_dir.join(format!("{parent_mod}.rs")));
            cands.push(src_dir.join(parent_mod).join("mod.rs"));
        } else {
            cands.push(src_dir.join("lib.rs"));
        }
    }
    for cand in cands {
        let Ok(text) = std::fs::read_to_string(&cand) else { continue };
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            for kw in ["struct ", "enum ", "union ", "trait ", "type "] {
                if let Some(pos) = line.find(kw) {
                    if pos > 0 && line.as_bytes()[pos - 1].is_ascii_alphanumeric() {
                        continue;
                    }
                    let after = &line[pos + kw.len()..];
                    let ident_str = after.strip_prefix("r#").unwrap_or(after);
                    if let Some(rest) = ident_str.strip_prefix(item) {
                        if rest.chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_') {
                            let name_byte = line.len() - after.len();
                            let start_col = line[..name_byte].chars().count() as u32 + 1;
                            let end_col = start_col + (after.len() - rest.len()) as u32;
                            let ln = (idx + 1) as u32;
                            return Some(LiveLocation { file: cand, line: ln, col: start_col, end_line: ln, end_col, live: false });
                        }
                    }
                }
            }
        }
    }
    None
}

pub(crate) fn map_item_kind_to_def_kind(k: IK) -> DefKind {
    match k {
        IK::Mod | IK::ExternCrate => DefKind::Mod,
        IK::Struct => DefKind::Struct,
        IK::Enum => DefKind::Enum,
        IK::Union => DefKind::Union,
        IK::Trait => DefKind::Trait,
        IK::Fn => DefKind::Fn,
        IK::TypeAlias => DefKind::TyAlias,
        IK::Const => DefKind::Const,
        IK::Static => DefKind::Static,
        IK::Variant => DefKind::Variant,
        IK::Field => DefKind::Field,
        IK::AssocFn => DefKind::AssocFn,
        IK::AssocTy => DefKind::AssocTy,
        IK::AssocConst => DefKind::AssocConst,
        IK::Macro => DefKind::Macro,
        IK::Impl | IK::Use => DefKind::Other,
    }
}

pub(crate) fn lookup_live_text(abs: &Path, canon: &Path, manual: &HashMap<PathBuf, String>, overlays: Option<&OverlayManager>) -> Option<String> {
    if let Some(t) = manual.get(canon).or_else(|| manual.get(abs)) {
        return Some(t.clone());
    }
    let ov = overlays?;
    if let Some(s) = canon.to_str().and_then(|s| ov.get(s)).or_else(|| abs.to_str().and_then(|s| ov.get(s))) {
        return Some(s.text.clone());
    }
    ov.open_file_paths()
        .into_iter()
        .filter(|ps| {
            let p = Path::new(ps);
            p == abs || p == canon || p.canonicalize().is_ok_and(|c| c == canon)
        })
        .find_map(|ps| ov.get(&ps).map(|d| d.text.clone()))
}
