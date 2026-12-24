/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The files of a crate that have other items than the index, for the types of code in its other files. What such a file declares
//! is read from its text once a type leads there.

use std::sync::{Arc, OnceLock};

use ridx_format::GenericParamKind;
use ridx_syntax::name_res::{CrateDefMap, CrateSnapshot, FileId, GlobalDefId, ItemDb, ModuleTree};
use ridx_syntax::ty_infer::{Declarations, InferTyArena, InferTyId, TextItems, UnionFindTable};
use ridx_syntax::NodeId;

use super::parsed::CachedParsed;
use super::v5_db::RidxV5ItemDb;
use super::v5_refs::{LiveStateRef, SourceStore};

/// How many texts can lead from one to the next in a question. Two `type`s of two files that stand for each other never end.
const MAX_HOPS: u8 = 8;

/// A crate as it is now: its snapshot, the tree of its modules where that is another one, and the map of its items.
pub(super) type CrateNow<'a> = (&'a CrateSnapshot, Option<&'a ModuleTree>, &'a CrateDefMap);

/// A text with other items than the index.
pub(crate) struct ChangedText {
    pub parsed: Arc<CachedParsed>,
    declared: OnceLock<Declarations>,
}

impl ChangedText {
    pub fn new(parsed: Arc<CachedParsed>) -> Self {
        Self { parsed, declared: OnceLock::new() }
    }
}

impl<'w> RidxV5ItemDb<'w> {
    /// For names of `text`: the index and the map of its crate know the definitions in it by their places in other texts.
    pub(super) fn reading(self, text: &'w CachedParsed) -> Self {
        Self { reading: Some(text), ..self }
    }

    /// For types of code in `krate`, also where they lead to items that only the texts of its other files have.
    pub(super) fn within(self, krate: CrateNow<'w>) -> Self {
        Self { within: Some(krate), ..self }
    }
}

impl RidxV5ItemDb<'_> {
    /// The texts of the crate with other items than the index. Who reads one of them has asked that already, but for what the index
    /// itself has to know in between (`is_nested`): whether `Fresh` is `Clone`, when the question was about `Vec<Fresh>`.
    fn changed_texts_here(&self, is_nested: bool) -> impl Iterator<Item = &ChangedText> {
        let krate = self.within.filter(|_| self.hops < MAX_HOPS && !self.changed_texts.is_empty()).map(|(_, _, map)| map.krate);
        let texts = krate.into_iter().flat_map(|krate| self.changed_texts.range((krate, FileId(0))..=(krate, FileId::NONE)));
        texts.map(|(_, text)| text).filter(move |text| is_nested || self.reading.is_none_or(|read| read.file != text.parsed.file))
    }

    fn declared<'a>(&'a self, text: &'a ChangedText) -> Option<&'a Declarations> {
        let (snapshot, new_mod_tree, map) = self.within?;
        let read = || Declarations::read(text.parsed.tree(), snapshot, new_mod_tree, map, &self.from(&text.parsed), text.parsed.file);
        Some(text.declared.get_or_init(read))
    }

    /// The same for questions that come from `text`.
    fn from<'a>(&'a self, text: &'a CachedParsed) -> RidxV5ItemDb<'a> {
        let (src, state) = (SourceStore::Borrowed(&self.src), LiveStateRef::Borrowed(&self.state));
        RidxV5ItemDb { ws: self.ws, src, state, reading: Some(text), within: self.within, hops: self.hops + 1 }
    }

    pub(super) fn ask<R>(&self, text: &ChangedText, ask: impl FnOnce(TextItems<'_>) -> Option<R>) -> Option<R> {
        ask(self.declared(text)?.with(text.parsed.tree(), &self.from(&text.parsed)))
    }

    /// The first answer that `ask` gets from one of the texts.
    pub(super) fn in_texts<R>(&self, is_nested: bool, mut ask: impl FnMut(TextItems<'_>) -> Option<R>) -> Option<R> {
        self.changed_texts_here(is_nested).find_map(|text| self.ask(text, &mut ask))
    }

    /// The texts that have an `impl` of the trait `of` for `self_ty`. Nothing that is not known yet is bound by it.
    pub(super) fn texts_with_impl(
        &self,
        is_nested: bool,
        (of, self_ty, args): (GlobalDefId, InferTyId, &[InferTyId]),
        arena: &mut InferTyArena,
        vars: &mut UnionFindTable,
    ) -> Vec<&ChangedText> {
        let fits = |text: &&ChangedText| {
            let before = vars.start_snapshot();
            let is_solved = self.is_solved_in(text, (of, self_ty, args), arena, vars);
            vars.rollback_to(before);
            is_solved
        };
        self.changed_texts_here(is_nested).filter(fits).collect()
    }

    /// Whether `text` has such an `impl`. When it is the only one there, it tells what is not known yet.
    pub(super) fn is_solved_in(
        &self,
        text: &ChangedText,
        (of, self_ty, args): (GlobalDefId, InferTyId, &[InferTyId]),
        arena: &mut InferTyArena,
        vars: &mut UnionFindTable,
    ) -> bool {
        self.ask(text, |items| Some(items.solves(of, self_ty, args, arena, vars))) == Some(true)
    }

    /// The text of another file that declares `def` otherwise than the index knows it, and what is declared there.
    pub(super) fn text_of(&self, def: GlobalDefId) -> Option<(&ChangedText, &Declarations)> {
        self.text_declaring(def, false)
    }

    /// The same, with `is_nested` also for the text that is read.
    pub(super) fn text_declaring(&self, def: GlobalDefId, is_nested: bool) -> Option<(&ChangedText, &Declarations)> {
        let (_, _, map) = self.within?;
        // The index knows the file of an item that it had. The number of a new one does not tell its file.
        let file = if def.is_overlay() { None } else { Some(self.def_file(def)) };
        let may_have = !def.is_in_body() && (file.is_none() || def.krate == map.krate);
        let mut texts = self.changed_texts_here(is_nested).filter(|text| may_have && file.is_none_or(|file| text.parsed.file == file));
        texts.find_map(|text| Some((text, self.declared(text).filter(|declared| declared.has(def))?)))
    }

    /// The item `def` in the text of another file that declares it otherwise than the index knows it.
    pub(super) fn item_in_text(&self, def: GlobalDefId) -> Option<(&CachedParsed, NodeId)> {
        let (text, declared) = self.text_of(def)?;
        Some((&*text.parsed, declared.node_of(def)?))
    }

    /// What `ask` gets from the text of another file that declares `def` otherwise than the index knows it.
    pub(super) fn in_text_of<R>(&self, def: GlobalDefId, ask: impl FnOnce(TextItems<'_>) -> Option<R>) -> Option<R> {
        self.ask(self.text_of(def)?.0, ask)
    }

    /// The default of the parameter `param` of `def`, a type or a trait, wherever that is declared.
    pub(super) fn default_of_param(&self, def: GlobalDefId, param: u16, arena: &mut InferTyArena) -> Option<InferTyId> {
        match self.text_declaring(def, true) {
            Some((text, _)) => self.ask(text, |text| text.generic_param_default_ty(def, param, arena)),
            None => self.v5_generic_param_default_ty(def, param, arena),
        }
    }

    /// Whether that is worth a look.
    pub(super) fn may_have_default(&self, def: GlobalDefId, param: u16) -> bool {
        if self.text_declaring(def, true).is_some() {
            return true;
        }
        let def = self.canonical_def(def);
        let Some(reader) = self.reader_with(def) else { return true };
        let mut params = reader.generic_params_for_def(def.index).filter(|param| !matches!(param.kind, GenericParamKind::Lifetime) && !param.is_self());
        params.nth(param.into()).is_some_and(|param| param.has_default())
    }

    /// The names of the methods that the texts declare, for all types, and whether any has an `impl`.
    pub(super) fn methods_in_texts(&self) -> (Vec<&str>, bool) {
        let (mut names, mut has_impls) = (Vec::new(), false);
        for text in self.changed_texts_here(false) {
            let Some(declared) = self.declared(text) else { continue };
            declared.defs().collect_cst_method_names(text.parsed.tree(), &mut names);
            has_impls |= declared.defs().has_own_impls();
        }
        (names, has_impls)
    }

    /// The text of the `impl` or the field `def` that was numbered by its place there, and the place.
    pub(super) fn text_with_place(&self, def: GlobalDefId) -> Option<(&ChangedText, u32)> {
        let ((_, _, map), (file, place)) = (self.within?, def.place_in_another_text()?);
        Some((self.changed_texts.get(&(map.krate, *map.dirty_files.get(file)?))?, place))
    }

    /// What `ask` gets from the text of the `impl` `owner`, for its node there.
    pub(super) fn in_text_with<R>(&self, owner: GlobalDefId, ask: impl FnOnce(TextItems<'_>, u32) -> Option<R>) -> Option<R> {
        let (text, node) = self.text_with_place(owner)?;
        self.ask(text, |items| ask(items, node))
    }
}
