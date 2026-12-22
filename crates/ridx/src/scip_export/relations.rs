/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What implements what: a type and the traits its `impl`s name, an item of such an `impl` and the item of the trait.
//! Readers take the calls through a trait and the implementations of a type from these.

use super::collect::{item_named, Collector, Places};
use super::symbols::last_name;
use ridx_format::{DefEntry, DefKind, TyDefView, TyKindView};

/// Of a symbol: the symbols it implements, and whether a search for uses of one of the two should cover the other.
pub(super) type Relation = (u32, bool);

/// An item as an `impl` names it: the reader of its crate when the index has one, its path, and its
/// definition there.
struct Named<'a> {
    reader: Option<usize>,
    path: &'a str,
    definition: Option<&'a DefEntry>,
}

impl<'a> Collector<'a> {
    pub(super) fn relations(&mut self, own: &[usize], places: &Places<'a>) {
        let ws = self.ws;
        for &i in own {
            let reader = &ws.readers()[i];
            let arena = reader.ty_arena();
            for imp in reader.impls_iter().filter(|imp| !imp.is_negative() && !imp.is_reservation()) {
                let Some(of) = imp.trait_def().and_then(|id| arena.def(id)).map(|d| self.named(i, d)) else { continue };
                // The type may be another crate's: its relation goes with the information on symbols from outside.
                if let TyKindView::Adt { def, .. } = arena.kind(imp.self_ty()) {
                    let ty = arena.def(def).map(|d| self.named(i, d));
                    let kind = ty.as_ref().and_then(|t| t.definition).map_or(DefKind::Struct, |d| DefKind::from(d.kind));
                    if let Some(ty) = ty.and_then(|t| self.item(&t, None, kind, places)) {
                        let target = self.item(&of, None, DefKind::Trait, places);
                        self.relate(ty, target, false);
                    }
                }
                for index in imp.assoc_def_indices().chain(imp.assoc_tys().filter_map(|t| t.def_index)) {
                    let Some(item) = reader.definitions().get(index as usize) else { continue };
                    let Some(id) = self.defined(i, item, places) else { continue };
                    let target = self.item(&of, Some(reader.get_str(item.name_offset())), DefKind::from(item.kind), places);
                    self.relate(id, target, true);
                }
            }
        }
    }

    fn relate(&mut self, from: u32, to: Option<u32>, uses: bool) {
        if let Some(to) = to.filter(|&to| to != from) {
            self.out.relations.entry(from).or_default().insert((to, uses));
        }
    }

    fn named(&self, i: usize, d: TyDefView<'a>) -> Named<'a> {
        if let Some(index) = d.local_def_idx {
            return Named { reader: Some(i), path: d.path, definition: self.ws.readers()[i].definitions().get(index as usize) };
        }
        let readers = d.extern_unit.and_then(|unit| self.ws.unit_match().readers_for_unit(unit));
        let Some(&other) = readers.and_then(|r| r.first()) else { return Named { reader: None, path: d.path, definition: None } };
        let reader = &self.ws.readers()[other];
        let inner = d.path.strip_prefix(reader.crate_name()).and_then(|p| p.strip_prefix("::")).unwrap_or(d.path);
        let definition = reader.find_definition_by_path(inner).or_else(|| reader.find_definition_by_path(d.path));
        Named { reader: Some(other), path: d.path, definition }
    }

    /// The symbol of a definition the export has.
    fn defined(&mut self, reader: usize, d: &DefEntry, places: &Places<'a>) -> Option<u32> {
        let (span, path) = (d.span(), self.ws.readers()[reader].get_str(d.path_offset()));
        let file = self.file(reader, span.file_id())?;
        let items = places.get(&(file, span.start_line(), span.start_col()))?;
        item_named(items, path, last_name(path))
    }

    /// The symbol of a trait or a type, or of the trait's item `member`: the export's own, or that of an item outside it.
    fn item(&mut self, of: &Named<'a>, member: Option<&'a str>, kind: DefKind, places: &Places<'a>) -> Option<u32> {
        let base = of.definition.zip(of.reader).map_or(of.path, |(d, reader)| self.ws.readers()[reader].get_str(d.path_offset()));
        let path = member.map_or(base.to_string(), |name| format!("{base}::{name}"));
        let definition = match member {
            None => of.definition,
            Some(_) => of.reader.and_then(|r| self.ws.readers()[r].find_definition_by_path(&path)),
        };
        if let Some(id) = definition.zip(of.reader).and_then(|(d, reader)| self.defined(reader, d, places)) {
            return Some(id);
        }
        let name = member.unwrap_or_else(|| last_name(base));
        Some(self.external(of.reader, &path, name, kind))
    }
}
