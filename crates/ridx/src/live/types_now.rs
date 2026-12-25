/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether an edit changed the types of code that it did not touch. The index has the types of before. The live engine is asked for
//! the type in the indexed texts and in those of now: where the two answers are the same, the one of the index still holds.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::Path;

use ridx_format::WorkspaceIndex;
use ridx_syntax::name_res::{CrateId, FileId};
use ridx_syntax::SyntaxKind as K;

use super::changed_texts::ChangedText;
use super::disk_text::Newer;
use super::query::{LiveDb, LiveTy};
use super::query_infer::enclosing_fn;
use super::query_state::{CachedDirtyCrate, LiveEngine};
use super::query_ty_fmt::query_type_at;
use crate::overlay::OverlayManager;

/// Code that an edit left alone: an expression by its bytes in the text of now and in the indexed one, or a name by empty ranges
/// where it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OldCode {
    pub now: Range<u32>,
    pub indexed: Range<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeNow {
    /// The one that the index has.
    AsIndexed,
    Changed(LiveTy),
    /// The code does not tell it any more.
    Unknown,
}

/// What the engine knows of the edits, while it answers for the indexed texts.
struct Edits {
    crates: HashMap<usize, CachedDirtyCrate>,
    texts: BTreeMap<(CrateId, FileId), ChangedText>,
    newer: Vec<(usize, Box<Newer>)>,
}

impl LiveEngine {
    fn take_edits(&mut self) -> Edits {
        let newer = self.src.files.iter_mut().enumerate().filter_map(|(file, text)| Some((file, text.newer.take()?))).collect();
        Edits { crates: std::mem::take(&mut self.dirty_crates), texts: std::mem::take(&mut self.state.changed_texts), newer }
    }

    fn put_back(&mut self, edits: Edits) {
        (self.dirty_crates, self.state.changed_texts) = (edits.crates, edits.texts);
        for (file, newer) in edits.newer {
            self.src.files[file].newer.get_or_insert(newer);
        }
    }

    /// The type of the code `code` of the file that was read last, when it is known. See [`OldCode`].
    fn type_of(&mut self, ws: &WorkspaceIndex, unit: usize, (fid, canon): (FileId, &Path), items: u64, code: &Range<u32>) -> Option<LiveTy> {
        if code.is_empty() {
            query_type_at(ws, self, unit, fid, canon, items, code.start)
        } else {
            self.type_of_expr(ws, unit, (fid, canon), items, code)
        }
    }
}

impl LiveDb {
    /// Whether some item of the crate of `file` is not the one that was indexed.
    pub fn has_new_items(&mut self, ws: &WorkspaceIndex, file: &Path, overlays: Option<&OverlayManager>) -> bool {
        let activated = self.activate(ws, file, 0, overlays);
        activated.is_some_and(|(unit, ..)| self.engine.as_ref().is_some_and(|engine| engine.dirty_crates.contains_key(&unit)))
    }

    /// What the type of each of `codes` in `file` is now.
    pub fn types_now(&mut self, ws: &WorkspaceIndex, file: &Path, codes: &[OldCode], overlays: Option<&OverlayManager>) -> Vec<TypeNow> {
        let mut found = vec![TypeNow::AsIndexed; codes.len()];
        let edited = self.types_in_edited_code(ws, file, codes, overlays).unwrap_or_default();
        let is_known = |ty: &LiveTy| !ty.display.contains("{unknown}");
        // The index has no type in a file that is left out.
        if edited.is_empty() || self.engine.as_ref().is_some_and(|engine| engine.asked_left_out().is_some()) {
            edited.into_iter().filter_map(|(at, _, now)| Some((at, now.filter(is_known)?))).for_each(|(at, now)| found[at] = TypeNow::Changed(now));
            return found;
        }
        // The same questions about the indexed texts.
        let manual = std::mem::take(&mut self.manual_overlays);
        let Some(engine) = self.engine.as_mut() else { return found };
        let edits = engine.take_edits();
        if let Some((_, fid, canon)) = engine.locate_and_parse_file(ws, file, &HashMap::new(), None) {
            for (at, unit, now) in edited {
                let code = &codes[at].indexed;
                let items = engine.activate_unit_and_def_map_at(ws, unit, fid, &canon, &HashMap::new(), None, Some(code.start));
                let before = items.and_then(|items| engine.type_of(ws, unit, (fid, &canon), items, code));
                found[at] = match (before.filter(is_known), now.filter(is_known)) {
                    (Some(before), Some(now)) if !is_same(&before.full_display, &now.full_display) => TypeNow::Changed(now),
                    (Some(_), None) => TypeNow::Unknown,
                    _ => TypeNow::AsIndexed,
                };
            }
        }
        engine.put_back(edits);
        self.manual_overlays = manual;
        found
    }

    /// The types of those of `codes` that an edit can have changed: in a function that has another text, or in a crate with other
    /// items. Each with its number and the unit that compiles it.
    fn types_in_edited_code(&mut self, ws: &WorkspaceIndex, file: &Path, codes: &[OldCode], overlays: Option<&OverlayManager>) -> Option<Vec<(usize, usize, Option<LiveTy>)>> {
        self.sync_engine(ws);
        let (engine, manual) = (self.engine.as_mut()?, &self.manual_overlays);
        let (file_unit, fid, canon) = engine.locate_and_parse_file(ws, file, manual, overlays)?;
        let (mut maps, mut found) = (HashMap::new(), Vec::new());
        for (at, code) in codes.iter().enumerate() {
            let unit = engine.unit_for_cursor(ws, file_unit, &canon, code.now.start);
            let known = maps.get(&unit).copied();
            if known == Some(0) && engine.has_indexed_body(code.now.start) {
                continue;
            }
            // Without a map of its own a crate has the names of a module once something in it is asked about.
            let items = match known.filter(|&items| items != 0) {
                Some(items) => items,
                None => engine.activate_unit_and_def_map_at(ws, unit, fid, &canon, manual, overlays, Some(code.now.start))?,
            };
            maps.insert(unit, items);
            if items == 0 && engine.has_indexed_body(code.now.start) {
                continue;
            }
            let ty = engine.type_of(ws, unit, (fid, &canon), items, &code.now);
            found.push((at, unit, ty));
        }
        Some(found)
    }
}

impl LiveEngine {
    /// Whether the function around the byte `at` of the file read last has the text that was indexed.
    fn has_indexed_body(&self, at: u32) -> bool {
        let Some(parsed) = &self.parsed else { return true };
        if parsed.is_indexed() {
            return true;
        }
        let st = parsed.tree();
        let Some(function) = enclosing_fn(st, at, false) else { return false };
        let body = st.range(st.child(function, K::BlockExpr).unwrap_or(function));
        parsed.places.of(body.start as u32, body.end as u32).is_some()
    }
}

/// Whether two types are one as they are written: with the same paths, but for the start of one. What a function declares in its body
/// has no path in the text.
fn is_same(one: &str, other: &str) -> bool {
    let is_of_path = |c: char| c.is_alphanumeric() || matches!(c, '_' | ':');
    let paths = |ty: &str| ty.split(|c| !is_of_path(c)).map(str::to_string).collect::<Vec<_>>();
    let marks = |ty: &str| ty.replace(is_of_path, "");
    let ends_in = |long: &str, short: &str| long.strip_suffix(short).is_some_and(|start| start.is_empty() || start.ends_with("::"));
    let (one_paths, other_paths) = (paths(one), paths(other));
    let same_paths = || one_paths.iter().zip(&other_paths).all(|(one, other)| ends_in(one, other) || ends_in(other, one));
    // The path of one in a method is `<Format<I> as Display>::fmt::Local`.
    ends_in(one, other) || ends_in(other, one) || (marks(one) == marks(other) && one_paths.len() == other_paths.len() && same_paths())
}

#[cfg(test)]
mod tests {
    use super::is_same;

    #[test]
    fn a_type_is_told_from_one_of_the_same_name() {
        assert!(is_same("alloc::vec::Vec<app::run::Local>", "alloc::vec::Vec<Local>"));
        assert!(is_same("<app::Format<'_, I> as core::fmt::Display>::fmt::Local<'_, I>", "Local<'_, I>"));
        assert!(!is_same("a::Foo", "b::Foo") && !is_same("alloc::vec::Vec<u8>", "alloc::vec::Vec<u16>"));
        assert!(!is_same("&app::Foo", "app::Foo") && !is_same("app::Foo", "app::Of") && !is_same("app::Foo", "oo"));
        assert!(!is_same("(u8, u8)", "(u8, u8, u8)") && is_same("core::iter::Rev<Iter<'_, u8>>", "core::iter::Rev<core::slice::Iter<'_, u8>>"));
    }
}
