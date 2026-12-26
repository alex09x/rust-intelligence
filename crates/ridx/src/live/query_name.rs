/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a name stands for in the text as it is now: any part of a path, of a `use` item or of a macro call, by the name
//! resolution of its file, without inferring types.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use ridx_format::WorkspaceIndex;
use ridx_syntax::name_res::{
    CrateDefMap, CrateId, FileId, FileNameRes, GlobalDefId, ImplTargetKey, ItemDb, ItemKind, LocalItemData, LocalItemId, ModuleId, ResTarget, ResolvedRef,
};
use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::{NodeId, SyntaxKind, SyntaxTree};

use crate::lsp::navigation::declared::{field_of, is_declared_at};
use crate::overlay::OverlayManager;

use super::meta::LineIndex;
use super::parsed::CachedParsed;
use super::query::{LiveDb, LiveLocation};
use super::query_cfg::{is_inside_inactive_target_cfg, left_out_parts};
use super::query_loc::resolve_def_location;
use super::query_state::LiveEngine;
use super::v5_db::{RidxV5ItemDb, IMPL_SYNTH_BIT, PROC_MACRO_SYNTH_BIT, TY_DEF_SYNTH_BIT};

/// What a name stands for. At least one of the two is known, but for a crate that is not indexed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameTarget {
    /// The definition the index has of it: its reader and its number there. The root module for the name of a crate.
    pub indexed: Option<(usize, u32)>,
    /// Where it is declared, when that is in text the index has not compiled.
    pub place: Option<LiveLocation>,
}

impl LiveDb {
    /// What the name at `byte_offset` stands for (any part of a path, of a `use` item or of a macro call), by name
    /// resolution over the text as it is now.
    pub fn name_target(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, byte_offset: u32, overlays: Option<&OverlayManager>) -> Option<NameTarget> {
        self.name_targets(ws, file, &[byte_offset], overlays)?.pop()?
    }

    /// [`Self::name_target`] for several names of one file, each as the unit that compiles it sees it: code behind `#[cfg(test)]` is in
    /// another one than the rest.
    pub fn name_targets(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, names: &[u32], overlays: Option<&OverlayManager>) -> Option<Vec<Option<NameTarget>>> {
        self.name_targets_in(ws, file, None, (names, false), overlays)
    }

    /// The same, were `text` the text of the file. It has all items at the same bytes. `of_fields`: braces with fields are behind the names, and
    /// it is asked whose these are. For `type Small = Config<u8>` that is `Config`.
    pub fn name_targets_in(
        &mut self,
        ws: &WorkspaceIndex,
        file: impl AsRef<Path>,
        text: Option<&str>,
        (names, of_fields): (&[u32], bool),
        overlays: Option<&OverlayManager>,
    ) -> Option<Vec<Option<NameTarget>>> {
        let file = file.as_ref();
        self.activate(ws, file, *names.first()?, overlays)?;
        let units = self.units_of_names(ws, file, names, overlays)?;
        let mut targets = vec![None; names.len()];
        for unit in units.iter().copied().collect::<BTreeSet<usize>>() {
            let (numbers, of_unit): (Vec<usize>, Vec<u32>) = names.iter().enumerate().filter(|(number, _)| units[*number] == unit).map(|(number, &name)| (number, name)).unzip();
            let Some((r_idx, fid, canon)) = self.activate(ws, file, of_unit[0], overlays) else { continue };
            let engine = self.engine.as_mut()?;
            let parsed = engine.parsed.clone()?;
            let asked = text.map_or_else(|| parsed.clone(), |text| engine.another_text(&parsed, text.to_string()));
            let mut found = query_names_at(ws, engine, &(r_idx, fid, canon.clone()), &asked, (&of_unit, of_fields));
            if text.is_some() {
                let places = found.iter_mut().flatten().filter_map(|target| target.place.as_mut());
                places.filter(|place| place.live && place.file == canon).for_each(|place| take_to(place, &asked, &parsed));
            }
            let found = if of_fields { found } else { self.with_functions_of_types(ws, &(r_idx, fid, canon), &of_unit, found) };
            numbers.into_iter().zip(found).for_each(|(number, found)| targets[number] = found);
        }
        Some(targets)
    }

    /// What the name at `byte_offset` of `file` declares: an item, a variant, a member of an `impl` or a trait. A field only while nothing
    /// of its struct was edited.
    pub fn declared_target(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, byte_offset: u32, overlays: Option<&OverlayManager>) -> Option<NameTarget> {
        let asked = self.activate(ws, file.as_ref(), byte_offset, overlays)?;
        self.declared_in(ws, &asked, byte_offset)
    }

    /// The same, and the place of the name itself when it declares what has no number: a field, a variant or a parameter in text that the
    /// index does not have.
    pub fn declaration_at(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, byte_offset: u32, overlays: Option<&OverlayManager>) -> Option<NameTarget> {
        let asked = self.activate(ws, file.as_ref(), byte_offset, overlays)?;
        self.declared_in(ws, &asked, byte_offset).or_else(|| {
            let parsed = self.engine.as_ref()?.parsed.as_ref()?;
            let name = ridx_format::raw_names::token_at(&parsed.src, byte_offset as usize).filter(|name| is_declared_at(parsed.tree(), name.start))?;
            Some(NameTarget { indexed: None, place: Some(place(&asked.2, &parsed.src, &parsed.lines, (name.start as u32, name.end as u32), true)) })
        })
    }

    /// Whether a `#[cfg(…)]` in the text of `file` leaves out the code at the byte `byte_offset`, in all crates.
    pub fn is_left_out_at(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, byte_offset: u32, overlays: Option<&OverlayManager>) -> bool {
        let Some((r_idx, _, canon)) = self.activate(ws, file.as_ref(), byte_offset, overlays) else { return false };
        let Some((engine, parsed)) = self.engine.as_ref().and_then(|engine| Some((engine, engine.parsed.as_ref()?))) else { return false };
        is_inside_inactive_target_cfg(parsed.tree(), byte_offset, &RidxV5ItemDb::view(ws, &engine.src, &engine.state), r_idx, &canon)
    }

    /// The code of `file` that a `#[cfg(…)]` in its text leaves out, in all crates: the bytes of each item or statement.
    pub fn left_out_code(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, overlays: Option<&OverlayManager>) -> Vec<std::ops::Range<usize>> {
        self.sync_engine(ws);
        let Some(engine) = self.engine.as_mut() else { return Vec::new() };
        let Some((unit, _, canon)) = engine.locate_and_parse_file(ws, file.as_ref(), &self.manual_overlays, overlays) else { return Vec::new() };
        // That gets the conditions of the units ready that have the file.
        let unit = engine.unit_for_cursor(ws, unit, &canon, 0);
        let Some(parsed) = engine.parsed.as_ref().filter(|parsed| parsed.src.contains("cfg")) else { return Vec::new() };
        left_out_parts(parsed.tree(), &RidxV5ItemDb::view(ws, &engine.src, &engine.state), unit, &canon)
    }

    /// The item of a trait that the member of an `impl` at the byte `byte_offset` of `file` is the implementation of, in text that the index
    /// does not have.
    pub fn trait_item_at(&mut self, ws: &WorkspaceIndex, file: impl AsRef<Path>, byte_offset: u32, overlays: Option<&OverlayManager>) -> Option<NameTarget> {
        let (r_idx, fid, canon) = self.activate(ws, file.as_ref(), byte_offset, overlays)?;
        let engine = self.engine.as_ref()?;
        let parsed = engine.parsed.clone()?;
        let name = ridx_format::raw_names::token_at(&parsed.src, byte_offset as usize)?;
        let now = engine.active_def_map(r_idx)?;
        let (_, _, dm) = now;
        let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state).reading(&parsed).within(now);
        let member = dm.member_at(Some(&db), fid, name.start as u32, name.end as u32)?;
        let of = dm.local_impls.impls.get(member.owner_impl.0 as usize)?.trait_def;
        let item = dm.resolve_trait_assoc(&db, of, norm_ident(&parsed.src[name]), member.kind.ns_mask(false))?;
        declared(&db, dm, &canon, &parsed, parsed.tree(), item.def, LocalItemId::NONE)
    }

    fn declared_in(&self, ws: &WorkspaceIndex, (r_idx, fid, canon): &(usize, FileId, PathBuf), byte_offset: u32) -> Option<NameTarget> {
        let (r_idx, fid) = (*r_idx, *fid);
        let engine = self.engine.as_ref()?;
        let parsed = engine.parsed.clone()?;
        let name = ridx_format::raw_names::token_at(&parsed.src, byte_offset as usize)?;
        let (start, end) = (name.start as u32, name.end as u32);
        let now = engine.active_def_map(r_idx)?;
        let (_, _, dm) = now;
        let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state).reading(&parsed).within(now);
        let item = dm.item_at(Some(&db), fid, start, end).map(|item| (item.index_def, item.id));
        let member = || dm.member_at(Some(&db), fid, start, end).map(|member| (member.def, LocalItemId::NONE));
        let indexed = || Some((db.def_at_byte_span(CrateId(r_idx as u32), fid, start, end), LocalItemId::NONE)).filter(|(def, _)| def.is_some());
        let (def, local) = item.or_else(member).or_else(indexed)?;
        declared(&db, dm, canon, &parsed, parsed.tree(), def, local)
    }

    /// Where the text of now has the name that the indexed text of `file` has at `line` and `col`, from 1. In an item that was not edited its
    /// tokens tell that. The name of one that was is found by its number, `def`: a unit and the definition there.
    pub fn place_now(
        &mut self,
        ws: &WorkspaceIndex,
        file: impl AsRef<Path>,
        (line, col): (u32, u32),
        def: Option<(usize, u32)>,
        overlays: Option<&OverlayManager>,
    ) -> Option<LiveLocation> {
        self.sync_engine(ws);
        let engine = self.engine.as_mut()?;
        let (unit, fid, canon) = engine.locate_and_parse_file(ws, file.as_ref(), &self.manual_overlays, overlays)?;
        for (r_idx, number) in [Some((unit, None)), def.map(|(unit, number)| (unit, Some(number)))].into_iter().flatten() {
            engine.activate_unit_and_def_map(ws, r_idx, fid, &canon, &self.manual_overlays, overlays)?;
            let Some(now) = engine.active_def_map(r_idx) else { continue };
            let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state).within(now);
            let krate = CrateId(r_idx as u32);
            let kept = || {
                let text = &engine.src.files[fid.0 as usize];
                let name = ridx_format::raw_names::token_at(&text.text, text.lines.to_byte(&text.text, line, col)? as usize)?;
                place_in_file(&db, now.2, fid, db.kept_of(krate, fid)?.here(name.start as u32, name.end as u32)?)
            };
            let found = number.map_or_else(kept, |number| place_of_number(&db, now.2, GlobalDefId::new(krate, number)));
            if let Some(found) = found.filter(|place| place.live) {
                return Some(found);
            }
        }
        None
    }

    /// The unit that compiles each of the bytes `names` of `file`.
    fn units_of_names(&mut self, ws: &WorkspaceIndex, file: &Path, names: &[u32], overlays: Option<&OverlayManager>) -> Option<Vec<usize>> {
        let engine = self.engine.as_mut()?;
        let (file_unit, _, canon) = engine.locate_and_parse_file(ws, file, &self.manual_overlays, overlays)?;
        Some(names.iter().map(|&name| engine.unit_for_cursor(ws, file_unit, &canon, name)).collect())
    }

    /// What the names at the bytes `names` of `new` would stand for, were `new` written at `byte_offset` of the file.
    pub fn name_targets_if_written(
        &mut self,
        ws: &WorkspaceIndex,
        file: impl AsRef<Path>,
        byte_offset: u32,
        new: &str,
        names: &[u32],
        overlays: Option<&OverlayManager>,
    ) -> Option<Vec<Option<NameTarget>>> {
        let (r_idx, fid, canon) = self.activate(ws, file.as_ref(), byte_offset, overlays)?;
        let engine = self.engine.as_mut()?;
        let parsed = engine.parsed.clone()?;
        let edited = parsed.with_more(byte_offset as usize, new)?;
        let names: Vec<u32> = names.iter().map(|at| byte_offset + at).collect();
        Some(query_names_at(ws, engine, &(r_idx, fid, canon), &edited, (&names, false)))
    }
}

/// Takes `found` from the lines and columns of `from` to those of `to`, which has all at the same bytes.
fn take_to(found: &mut LiveLocation, from: &CachedParsed, to: &CachedParsed) {
    let byte = |line: u32, col: u32| from.lines.to_byte(&from.src, line, col);
    if let (Some(start), Some(end)) = (byte(found.line, found.col), byte(found.end_line, found.end_col)) {
        *found = place(&found.file, &to.src, &to.lines, (start, end), found.live);
    }
}

/// The text that the def map `dm` has the places of, for a file of its crate, and whether that is another one than was
/// indexed.
fn text_of<'d>(db: &'d RidxV5ItemDb<'_>, dm: &CrateDefMap, file: FileId) -> Option<(&'d str, &'d LineIndex, bool)> {
    let indexed = db.src.files.get(file.0 as usize)?;
    let changed = db.changed_texts.get(&(dm.krate, file)).filter(|_| dm.is_dirty_file(file));
    Some(changed.map_or((indexed.text.as_str(), &indexed.lines, false), |c| (c.parsed.src.as_str(), &c.parsed.lines, true)))
}

/// Bytes of a file of the crate of `dm` as a place in its text: the one it has now where that has other items.
fn place_in_file(db: &RidxV5ItemDb<'_>, dm: &CrateDefMap, file: FileId, bytes: (u32, u32)) -> Option<LiveLocation> {
    let (text, lines, changed) = text_of(db, dm, file)?;
    Some(place(db.src.ws_root.join(&db.src.files[file.0 as usize].rel_path).as_path(), text, lines, bytes, changed))
}

/// The item of the crate's text that has the number `def`: the one of the index, or the one it got for want of that.
pub(super) fn item_numbered(dm: &CrateDefMap, def: GlobalDefId) -> Option<&LocalItemData> {
    dm.items.iter().find(|it| it.file.is_some() && (it.index_def == def || (def.is_overlay() && def.index == 0x8000_0000 | it.id.0)))
}

/// Where the text of the crate declares what has the number `def`: an item, a member of an `impl` or a trait, a module.
pub(super) fn place_of_number(db: &RidxV5ItemDb<'_>, dm: &CrateDefMap, def: GlobalDefId) -> Option<LiveLocation> {
    if let Some(module) = def.new_module() {
        return place_of_module(db, dm, module);
    }
    if let Some(it) = item_numbered(dm, def).filter(|it| it.span_end > it.span_start) {
        return place_in_file(db, dm, it.file, (it.span_start, it.span_end));
    }
    let member = dm.local_impls.assoc_items.iter().find(|m| m.def == def && m.span_end > m.span_start)?;
    place_in_file(db, dm, member.file, (member.span_start, member.span_end))
}

/// Where a module is that only the text of the crate has: the start of its file, or its name where it is declared.
fn place_of_module(db: &RidxV5ItemDb<'_>, dm: &CrateDefMap, module: ModuleId) -> Option<LiveLocation> {
    let m = dm.mod_tree.modules.get(module.0 as usize)?;
    if !m.is_inline() && m.file.is_some() {
        return place_in_file(db, dm, m.file, (0, 0));
    }
    let st = ridx_syntax::parse(text_of(db, dm, m.decl_file)?.0);
    let names = (0..st.nodes.len() as u32).map(NodeId).filter(|&n| st.kind(n) == SyntaxKind::Module).filter_map(|n| st.child(n, SyntaxKind::Name));
    // The module tree may have been made from the file as it was indexed: of two modules of one name, the closer one.
    let name = names.filter(|&n| norm_ident(st.text(n)) == dm.mod_tree.name(module)).min_by_key(|&n| (st.range(n).start as u32).abs_diff(m.decl_start))?;
    let bytes = st.range(name);
    place_in_file(db, dm, m.decl_file, (bytes.start as u32, bytes.end as u32))
}

pub(super) fn place(file: &Path, text: &str, lines: &LineIndex, (start, end): (u32, u32), live: bool) -> LiveLocation {
    let ((line, col), (end_line, end_col)) = (lines.to_line_col(text, start), lines.to_line_col(text, end));
    LiveLocation { file: file.to_path_buf(), line, col, end_line, end_col, live }
}

/// What the names at the bytes `at` of the file `fid`, with the text of `parsed`, stand for in unit `r_idx`. `of_fields`: see
/// [`LiveDb::name_targets_in`].
fn query_names_at(ws: &WorkspaceIndex, engine: &mut LiveEngine, unit: &(usize, FileId, PathBuf), parsed: &CachedParsed, asked: (&[u32], bool)) -> Vec<Option<NameTarget>> {
    loop {
        let found = names_at(ws, engine, unit, parsed, asked);
        if !engine.read_asked(ws) {
            return found;
        }
    }
}

fn names_at(
    ws: &WorkspaceIndex,
    engine: &mut LiveEngine,
    (r_idx, fid, canon): &(usize, FileId, PathBuf),
    parsed: &CachedParsed,
    (at, of_fields): (&[u32], bool),
) -> Vec<Option<NameTarget>> {
    let (r_idx, fid) = (*r_idx, *fid);
    let st = parsed.tree();
    let cache = std::mem::take(&mut engine.shared_ext_cache);
    let Some((snap, mod_tree, dm)) = engine.active_def_map(r_idx) else {
        engine.shared_ext_cache = cache;
        return vec![None; at.len()];
    };
    snap.put_ext_cache(cache);
    let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state).reading(parsed).within((snap, mod_tree, dm));
    let mut names = FileNameRes::new();
    snap.resolve_dirty_file_paths_into(&db, mod_tree, dm, fid, st, &mut names);
    let cache = snap.take_ext_cache();
    let target = |&at: &u32| {
        if let Some((def, local)) = names.owner_of_fields_at(at).filter(|_| of_fields) {
            return declared(&db, dm, canon, parsed, st, def, local);
        }
        let Some(found) = names.ref_at_offset(at).or_else(|| names.ref_at_offset(at.checked_sub(1)?)) else { return new_field_at(&db, dm, canon, parsed, &names, at) };
        // A name of a `use` stands for a type, a value and a macro at once: one of them, in this order.
        let r = names.refs_at_span(found.start, found.end).iter().min_by_key(|r| namespace(r))?;
        let in_file = |start, end| Some(NameTarget { indexed: None, place: Some(place(canon, &parsed.src, &parsed.lines, (start, end), true)) });
        match r.target {
            ResTarget::Local(id) => in_file(names.local_data(id).name_start, names.local_data(id).name_end),
            ResTarget::Generic(id) => in_file(names.generic_data(id).name_start, names.generic_data(id).name_end),
            ResTarget::Prim(_) => None,
            ResTarget::Def { def, local, .. } => declared(&db, dm, canon, parsed, st, def, local),
            ResTarget::SelfTy { target: ImplTargetKey::Adt(def), .. } => declared(&db, dm, canon, parsed, st, def, LocalItemId::NONE),
            ResTarget::SelfTy { trait_def, .. } => declared(&db, dm, canon, parsed, st, trait_def, LocalItemId::NONE),
        }
    };
    let targets = at.iter().map(target).collect();
    engine.shared_ext_cache = cache;
    targets
}

/// The field that the name before a `:` at the byte `at` stands for, in the braces behind the name of a struct or a variant: `Config { size: 1 }`.
/// Of those that the index has the resolution of names tells that. This is one in changed text.
fn new_field_at(db: &RidxV5ItemDb<'_>, dm: &CrateDefMap, canon: &Path, parsed: &CachedParsed, names: &FileNameRes, at: u32) -> Option<NameTarget> {
    let st = parsed.tree();
    let label = ridx_format::raw_names::token_at(&parsed.src, at as usize)?;
    let field = Some(st.covering(label.start)).filter(|&field| matches!(st.kind(field), SyntaxKind::RecordExprField | SyntaxKind::RecordPatField))?;
    let braces = st.ancestors(field).find(|&node| matches!(st.kind(node), SyntaxKind::RecordExpr | SyntaxKind::RecordPat))?;
    let path = st.children(st.child(braces, SyntaxKind::Path)?).last()?;
    let (def, local) = names.owner_of_fields_at(st.range(path).start as u32)?;
    let of = declared(db, dm, canon, parsed, st, def, local)?.place?;
    let is_in = |file: FileId| of.file == db.src.path_of(file);
    let elsewhere = || db.changed_texts.iter().find(|((krate, file), _)| *krate == dm.krate && is_in(*file)).map(|(_, text)| &*text.parsed);
    let text = if of.file == canon || is_in(parsed.file) { parsed } else { elsewhere()? };
    let of_byte = text.lines.to_byte(&text.src, of.line, of.col)?;
    let name = field_of(text.tree(), of_byte as usize, ridx_format::raw_names::of_token(&parsed.src[label]))?;
    Some(NameTarget { indexed: None, place: Some(place(&of.file, &text.src, &text.lines, (name.start as u32, name.end as u32), true)) })
}

fn namespace(r: &ResolvedRef) -> u8 {
    match r.target {
        ResTarget::Def { kind: ItemKind::Macro, .. } => 2,
        ResTarget::Def { kind: ItemKind::Fn | ItemKind::Const | ItemKind::Static | ItemKind::AssocFn | ItemKind::AssocConst, .. } => 1,
        _ => 0,
    }
}

/// The definition `def` of the index, or the item `local` of the crate's text, with its place in changed text.
pub(super) fn declared(
    db: &RidxV5ItemDb<'_>,
    dm: &CrateDefMap,
    canon: &Path,
    parsed: &CachedParsed,
    st: &SyntaxTree<'_>,
    def: GlobalDefId,
    local: LocalItemId,
) -> Option<NameTarget> {
    let in_index = def.is_some() && def.krate != CrateId::LOCAL_OVERLAY && def.place_in_another_text().is_none();
    let canonical = if in_index { db.canonical_def(def) } else { def };
    let canonical = db.function_making(canonical).unwrap_or(canonical);
    let numbered = in_index && canonical.index & (IMPL_SYNTH_BIT | PROC_MACRO_SYNTH_BIT | TY_DEF_SYNTH_BIT) == 0;
    let indexed = numbered.then_some((canonical.krate.0 as usize, canonical.index));
    let place = place_in_text(db, dm, canon, parsed, st, def, local).filter(|p| p.live || !in_index);
    let place = place.or_else(|| if in_index && !numbered { resolve_def_location(db, dm, canon, parsed, None, canonical) } else { None });
    (indexed.is_some() || place.is_some()).then_some(NameTarget { indexed, place })
}

/// The bytes of the name that starts at the byte `start` of `text`.
fn name_at(text: &str, start: u32) -> Option<std::ops::Range<usize>> {
    let start = start as usize;
    let len = text.get(start..)?.find(|c: char| !(c == '_' || c == '#' || c.is_alphanumeric()));
    Some(start..len.map_or(text.len(), |len| start + len))
}

/// Where the text of the crate declares the item `local`, or the one known as `def`.
fn place_in_text(db: &RidxV5ItemDb<'_>, dm: &CrateDefMap, canon: &Path, parsed: &CachedParsed, st: &SyntaxTree<'_>, def: GlobalDefId, local: LocalItemId) -> Option<LiveLocation> {
    // An item inside a function body is numbered by its node, or by the byte its name starts at (a variant).
    let in_body = if def.is_overlay() { def.index >> 28 } else { 0 };
    if matches!(in_body, 0x9..=0xB) {
        let number = def.index & 0x0FFF_FFFF;
        let name = if in_body == 0x9 { st.range(st.child(NodeId(number), SyntaxKind::Name)?) } else { name_at(st.src, number)? };
        return Some(place(canon, &parsed.src, &parsed.lines, (name.start as u32, name.end as u32), true));
    }
    if let Some((text, start)) = db.text_with_place(def) {
        let name = name_at(&text.parsed.src, start)?;
        return place_in_file(db, dm, text.parsed.file, (name.start as u32, name.end as u32));
    }
    if let Some(it) = dm.items.get(local.0 as usize).filter(|it| it.file.is_some() && it.span_end > it.span_start) {
        return place_in_file(db, dm, it.file, (it.span_start, it.span_end));
    }
    if def.is_some() {
        place_of_number(db, dm, def)
    } else {
        None
    }
}
