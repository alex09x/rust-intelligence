/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Names in code that a `#[cfg(…)]` leaves out. The index has none of them, and for the rest of the crate that code is not there. So it is
//! asked about in the texts that the files would have where its conditions hold.

use super::conditions::{conditions_around, conditions_of_macros, macro_of, Condition, Flag, Macros};
use super::places::Span;
use super::setting::{settings, Setting};
use super::typed::{file_of, name_of, Same, Texts, Told, Uses};
use super::{byte_at, byte_of_place, Asked, Place};
use crate::live::{LiveLocation, NameAt};
use crate::lsp::is_new_file;
use crate::lsp::navigation::live_db_for;
use crate::lsp::position_converter::{Moved, PositionConverter};
use ridx_format::{raw_names, DefKind, WorkspaceIndex};
use ridx_syntax::SyntaxKind as K;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Whether the package that `file` is in is compiled with a flag.
pub(super) fn flags_of<'w>(ws: &'w WorkspaceIndex, file: &str) -> impl Fn(&Flag) -> bool + 'w {
    let units = ws.reader_indices_for_file(file);
    let is_of_file = |target: &str| units.iter().any(|unit| ws.readers()[*unit].crate_name() == target.replace('-', "_"));
    let lacks_tests = ws.not_indexed().is_some_and(|missing| missing.iter().any(|of| of.tests && is_of_file(&of.target)));
    move |(name, value)| {
        let has = |unit: &usize| {
            let reader = &ws.readers()[*unit];
            value.as_ref().map_or_else(|| reader.has_cfg_flag(name), |value| reader.has_cfg_key_value(name, value))
        };
        units.iter().any(has) || lacks_tests && name == "test"
    }
}

/// Files as they are in a setting, for what the live engine is asked until this is dropped.
pub(super) struct Configuration<'a> {
    ws: &'a WorkspaceIndex,
    /// The ones that have another text there.
    texts: BTreeMap<String, String>,
}

impl<'a> Configuration<'a> {
    /// The one with `texts`. `asked`: the files that it is asked about.
    pub fn new<'f>(of: &Texts<'a>, texts: BTreeMap<String, String>, asked: impl Iterator<Item = &'f str>) -> Self {
        let live = live_db_for(of.ws);
        let mut live = live.lock().unwrap_or_else(|e| e.into_inner());
        texts.iter().for_each(|(file, text)| live.set_file_overlay(file, text));
        live.ask_together(of.ws, &asked.collect::<Vec<_>>(), Some(of.now));
        Self { ws: of.ws, texts }
    }

    /// The text that `file` has there, when that is another one.
    pub fn text_of(&self, file: &str) -> Option<&str> {
        self.texts.get(file).map(String::as_str)
    }

    /// The one where `conditions` hold in the package of `file`. `files`: the ones that can have another text there, with those of now. `None` when none
    /// has.
    fn of_files(of: &Texts<'a>, conditions: BTreeSet<Condition>, file: &str, files: BTreeMap<String, String>) -> Option<Self> {
        let is_set = flags_of(of.ws, file);
        let (setting, _) = settings(std::iter::once(conditions), &is_set).pop()?;
        let texts: BTreeMap<String, String> = files.into_iter().filter_map(|(file, text)| Some((file, setting.text(&text, &is_set)?))).collect();
        (!texts.is_empty()).then(|| Self::new(of, texts, std::iter::empty()))
    }
}

impl Drop for Configuration<'_> {
    fn drop(&mut self) {
        let live = live_db_for(self.ws);
        let mut live = live.lock().unwrap_or_else(|e| e.into_inner());
        self.texts.keys().for_each(|file| live.clear_file_overlay(file));
        live.ask_together(self.ws, &[], None);
    }
}

impl Texts<'_> {
    /// Whether a `#[cfg(…)]` leaves out the code at the byte `at` of `file`.
    pub fn is_left_out(&self, file: &str, at: usize) -> bool {
        live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).is_left_out_at(self.ws, file, at as u32, Some(self.now))
    }

    /// Whether the code at `place` is left out, by itself or with the whole of its file.
    pub fn is_of_left_out(&self, place: &LiveLocation) -> bool {
        let file = name_of(&place.file);
        let Some(text) = self.text_now(&file) else { return false };
        let is_unindexed = self.ws.source_hash_for_file(&file).is_none();
        is_unindexed && !is_new_file(self.ws, &file, self.now) || self.is_left_out(&file, byte_of_place(&text, place))
    }

    /// The macros around the byte `at` of `text`, the file `file`, that put conditions around what they are called with, and the files that define
    /// them with their texts.
    fn macros_around(&self, file: &str, text: &str, at: usize) -> (Macros, BTreeMap<String, String>) {
        let tree = ridx_syntax::parse(text);
        let node = tree.covering(at);
        let calls = std::iter::once(node).chain(tree.ancestors(node)).filter(|&node| tree.kind(node) == K::MacroCall);
        let conditions = |call| {
            let (name, place) = (macro_of(&tree, call)?, (tree.range(call).start as u32, NameAt::Code));
            let seen = live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).names_in_scope(self.ws, file, place, &|other| other == name, Some(self.now))?;
            let declared = match self.known_target(seen.into_iter().find(|seen| seen.kind == DefKind::Macro)?.target)? {
                Ok(def) => file_of(&def),
                Err(place) => name_of(&place.file),
            };
            let text = self.text_now(&declared)?.into_owned();
            Some(((name.to_string(), conditions_of_macros(&text).remove(name)?), (declared, text)))
        };
        calls.filter_map(conditions).unzip()
    }

    /// Whether the byte `at` of `text`, the file `file`, is left out, by such a macro too.
    pub fn is_off(&self, file: &str, text: &str, at: usize) -> bool {
        let is_set = flags_of(self.ws, file);
        self.is_left_out(file, at) || self.macros_around(file, text, at).0.values().flatten().any(|one| !Setting::default().holds(one, &is_set))
    }

    /// The same for the place `at` of `text`, the document asked about, where the index does not know the name.
    pub fn is_unknown_and_left_out(&self, asked: &Asked, (at, text, byte): (Place, &str, usize)) -> bool {
        let before = self.files.get(&asked.file).map_or(Some(at.0), |moved| moved.line_before(at.0));
        let start = text[..byte].rfind('\n').map_or(0, |end| end + 1);
        let name = raw_names::token_at(text, byte).map_or("", |name| raw_names::of_token(&text[name]));
        let col = text[start..byte].chars().count() as u32 + 1;
        let is_known = |line: u32| self.ws.is_known_at(&self.ws.resolved_reader_file_ids(&asked.file), (line + 1, col), name);
        !before.is_some_and(is_known) && self.is_off(&asked.file, text, byte)
    }

    /// What `ask` answers about the byte `at` of `text`, the file `file`, as if the code there was compiled. `None` where it is.
    pub fn if_compiled<R>(&self, (file, text, at): (&str, &str, usize), ask: impl FnOnce() -> Option<R>) -> Option<R> {
        if !self.is_off(file, text, at) {
            return None;
        }
        let (macros, mut files) = self.macros_around(file, text, at);
        files.insert(file.to_string(), text.to_string());
        let _there = Configuration::of_files(self, conditions_around(&ridx_syntax::parse(text), at, &macros), file, files)?;
        ask()
    }
}

impl Uses<'_> {
    /// The names of `moved`, the file `file`, that are in code which is left out, on the lines that have the text which was indexed, with the
    /// conditions of that code. Of a file that the index does not have those are all, as of a module for another platform.
    pub fn left_out(&self, file: &str, moved: &Moved, macros: &Macros) -> Vec<(Span, BTreeSet<Condition>)> {
        let ws = self.texts.ws;
        let known_in = ws.resolved_reader_file_ids(file);
        let is_unread = |line: u32, col: u32| moved.line_before(line).is_some_and(|line| !ws.is_known_at(&known_in, (line + 1, col), self.name));
        let Some((names, tree, _)) = self.names(moved, |line, col| moved.is_unindexed || is_unread(line, col)) else { return Vec::new() };
        let parts = || live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).left_out_code(ws, file, Some(self.texts.now));
        let (parts, is_set) = ((!moved.is_unindexed).then(parts), flags_of(ws, file));
        let names = names.into_iter().map(|(span, at)| (span, at, conditions_around(&tree, at, macros)));
        // A macro can put a condition around what it is called with.
        let is_off = |conditions: &BTreeSet<Condition>| !conditions.iter().all(|one| Setting::default().holds(one, &is_set));
        let is_there = |at: usize, conditions: &BTreeSet<Condition>| parts.as_ref().is_none_or(|parts| parts.iter().any(|part| part.contains(&at)) || is_off(conditions));
        names.filter(|(_, at, conditions)| is_there(*at, conditions)).map(|(span, _, conditions)| (span, conditions)).collect()
    }

    /// What the names at `spans` of `moved`, the file `file`, are in the configuration `there`.
    pub fn told_there(&self, there: &Configuration<'_>, (file, moved): (&str, &Moved), spans: &HashSet<Span>, conv: &mut PositionConverter) -> Told {
        let lines: HashSet<u32> = spans.iter().map(|(start, _)| start.0).collect();
        let text = there.texts.get(file).unwrap_or(&moved.now).clone();
        let moved = if moved.is_unindexed { Moved::unindexed(text) } else { Moved::new(moved.indexed.clone(), text) };
        let mut told = self.told(file, &moved, |line, _| lines.contains(&line), conv);
        told.retain(|(span, _)| spans.contains(span));
        told
    }

    /// Tells the names of `told`, those of the file `file` that has the text `moved`, that nothing told so far and that are in code which a
    /// `#[cfg(…)]` leaves out. What is not told there either stays, as in the text of the index.
    pub fn tell_left_out(&self, (file, moved): (&str, &Moved), told: &mut Told, conv: &mut PositionConverter) {
        // The compiled code has nothing that is declared there either.
        let is_told = |same: Same| matches!(same, Same::Yes | Same::Declared);
        if !moved.now.contains("cfg") || told.iter().all(|(_, same)| is_told(*same)) {
            return;
        }
        let tree = ridx_syntax::parse(&moved.now);
        let mut left_out: BTreeMap<BTreeSet<Condition>, HashSet<Span>> = BTreeMap::new();
        for (span, same) in told.iter_mut().filter(|(_, same)| !is_told(*same)) {
            let at = byte_at(&moved.now, span.0);
            if self.texts.is_left_out(file, at) {
                *same = Same::No;
                left_out.entry(conditions_around(&tree, at, &BTreeMap::new())).or_default().insert(*span);
            }
        }
        for (conditions, spans) in left_out {
            let Some(there) = Configuration::of_files(&self.texts, conditions, file, BTreeMap::from([(file.to_string(), moved.now.clone())])) else { continue };
            let known = self.told_there(&there, (file, moved), &spans, conv);
            for (span, same) in known.into_iter().filter(|(_, same)| *same != Same::Unknown) {
                told.iter_mut().filter(|(known, _)| *known == span).for_each(|(_, known)| *known = same);
            }
        }
    }
}
