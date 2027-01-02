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

use super::conditions::{conditions_around, conditions_of_macros, macro_of, Condition, Macros};
use super::features::{Builds, Features};
use super::flags::flags_of;
use super::names_left_out::NamesLeftOut;
use super::places::Span;
use super::setting::Setting;
use super::target::Item;
use super::typed::{file_of, name_of, Same, Texts, Told, Uses};
use super::{byte_at, byte_of_place, Asked, Place};
use crate::live::{FlagsThere, LiveLocation, NameAt, SettingTexts};
use crate::lsp::is_new_file;
use crate::lsp::navigation::{live_db_for, SharedLiveDb};
use crate::lsp::position_converter::{Moved, PositionConverter};
use ridx_format::{raw_names, DefKind};
use ridx_syntax::SyntaxKind as K;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

/// Files as they are in a setting, for what the live engine is asked until this is dropped.
pub(super) struct Configuration {
    live: SharedLiveDb,
    /// The ones that have another text there.
    texts: Arc<SettingTexts>,
}

impl Configuration {
    /// The one with `texts`, those that the files have in `setting`, a setting of the package in the folder `package` beside the flags with the number
    /// `flags`. `asked`: the files that it is asked about.
    pub fn new<'f>(of: &Texts<'_>, (package, flags): (Option<&Path>, u64), (setting, texts): (&Setting, Arc<SettingTexts>), asked: impl Iterator<Item = &'f str>) -> Self {
        let there = package.zip(Some(setting.clone())).map(|(package, setting)| {
            let is_set = Box::new(move |name: &str, value: Option<&str>| setting.value(&(name.to_string(), value.map(str::to_string))));
            FlagsThere { package: package.to_path_buf(), is_set }
        });
        let mut key = DefaultHasher::new();
        (flags, setting, texts.keys().collect::<Vec<_>>()).hash(&mut key);
        let live = live_db_for(of.ws);
        live.lock().unwrap_or_else(|e| e.into_inner()).enter_setting(of.ws, (key.finish(), Arc::clone(&texts), there), &asked.collect::<Vec<_>>(), Some(of.now));
        Self { live, texts }
    }

    /// The text that `file` has there, when that is another one.
    pub fn text_of(&self, file: &str) -> Option<&str> {
        self.texts.get(file).map(|text| text.as_str())
    }

    /// The one where `conditions` hold in the package of `file`. `files`: the ones that can have another text there, with those of now. `None` when none
    /// has.
    fn of_files(of: &Texts<'_>, conditions: BTreeSet<Condition>, file: &str, files: BTreeMap<String, String>) -> Option<Self> {
        let is_set = flags_of(of.ws, file);
        let package = of.ws.reader_indices_for_file(file).first().and_then(|unit| of.ws.source_root_at(*unit));
        let features = package.map(Features::of).unwrap_or_default();
        let builds = Builds { features: &features, named: &BTreeSet::new(), refused: &[], is_set: &is_set, flags: 0 };
        let setting = builds.least(&conditions).unwrap_or_default();
        let texts: SettingTexts = files.into_iter().filter_map(|(file, text)| Some((file, setting.text(&text, &is_set)?.into()))).collect();
        (!texts.is_empty()).then(|| Self::new(of, (package, 0), (&setting, Arc::new(texts)), std::iter::empty()))
    }
}

impl Drop for Configuration {
    fn drop(&mut self) {
        self.live.lock().unwrap_or_else(|e| e.into_inner()).leave_setting();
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
        let is_unindexed = self.ws.compiled_hash(&file).is_none();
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
    /// conditions of that code. Of a file that the index does not have those are all, as of a module for another platform. `known_in`: the units that
    /// compile the file.
    pub fn left_out(&self, file: &str, (moved, known_in): (&Moved, &[(usize, u32)]), left_out: &NamesLeftOut) -> Vec<(Span, BTreeSet<Condition>)> {
        let ws = self.texts.ws;
        let is_unread = |line: u32, col: u32| moved.line_before(line).is_some_and(|line| !ws.is_known_at(known_in, (line + 1, col), self.name));
        let Some((names, parsed)) = self.names((file, moved), |line, col| moved.is_unindexed || is_unread(line, col)) else { return Vec::new() };
        let known = left_out.parts(file).filter(|_| moved.is_same()).map(<[_]>::to_vec);
        let parts = || known.unwrap_or_else(|| live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).left_out_code(ws, file, Some(self.texts.now)));
        let (parts, (_, is_set)) = ((!moved.is_unindexed).then(parts), left_out.flags(ws, file));
        let names = names.into_iter().map(|(span, at)| (span, at, conditions_around(parsed.tree(), at, left_out.macros())));
        // A macro can put a condition around what it is called with.
        let is_off = |conditions: &BTreeSet<Condition>| !conditions.iter().all(|one| Setting::default().holds(one, &is_set));
        let is_there = |at: usize, conditions: &BTreeSet<Condition>| parts.as_ref().is_none_or(|parts| parts.iter().any(|part| part.contains(&at)) || is_off(conditions));
        names.filter(|(_, at, conditions)| is_there(*at, conditions)).map(|(span, _, conditions)| (span, conditions)).collect()
    }

    /// What the names at `spans` of `moved`, the file `file`, are in the configuration `there`. See [`Self::told_or_never`].
    pub fn told_there(
        &self,
        there: &Configuration,
        (file, moved): (&str, &Moved),
        spans: &HashSet<Span>,
        conv: &mut PositionConverter,
        seen: &mut dyn FnMut(Span, &Item<'_>),
    ) -> Told {
        let lines: HashSet<u32> = spans.iter().map(|(start, _)| start.0).collect();
        let text = there.text_of(file).unwrap_or(&moved.now).to_string();
        let moved = if moved.is_unindexed { Moved::unindexed(text) } else { Moved::new(moved.indexed.clone(), text) };
        let mut told = self.told_or_never(file, &moved, |line, _| lines.contains(&line), conv, seen);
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
            let known = self.told_there(&there, (file, moved), &spans, conv, &mut |_, _| {});
            for (span, same) in known.into_iter().filter(|(_, same)| *same != Same::Unknown) {
                let same = if same == Same::Never { Same::No } else { same };
                told.iter_mut().filter(|(known, _)| *known == span).for_each(|(_, known)| *known = same);
            }
        }
    }
}
