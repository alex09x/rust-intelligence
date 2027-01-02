/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether the texts of a crate or a unit of the index tells what a name in a file stands for.

use super::by_text::{ByText, Told};
use super::look::unknown_calls;
use super::target::Item;
use super::text_crates::Beside;
use super::typed::{is_member, Texts};
use super::visibilities::line_and_col;
use crate::lsp::editing::alias_names::ParsedText;
use crate::lsp::editing::spelling::takes_code;
use crate::overlay::macro_args::MacroArgs;
use ridx_format::{raw_names, ResolvedDefinition};
use ridx_syntax::SyntaxTree;
use std::ops::Range;

impl<'a> Texts<'a> {
    /// The crates that `file` is known by when these are its texts alone, and what the index has beside it.
    pub fn by_text(&self, file: &str) -> Option<(ByText<'a, 'a>, Beside)> {
        let of = self.files.get(file)?.by_text.as_deref()?;
        Some((ByText { texts: *self, of }, of.beside(file)))
    }

    /// What the names at the bytes `names` of `file` stand for, none of them behind a dot. For those in strings `text` is the one without them.
    /// `of_fields`: see [`LiveDb::name_targets_in`](crate::live::LiveDb::name_targets_in).
    pub fn targets(&self, file: &str, text: Option<&str>, (names, of_fields): (&[usize], bool)) -> Vec<Option<Item<'a>>> {
        let by_unit = || self.targets_by_unit(file, text, (names, of_fields));
        let Some((of, beside)) = self.by_text(file).filter(|_| !names.is_empty()) else { return by_unit() };
        if beside == Beside::Nothing {
            return if text.is_some() { vec![None; names.len()] } else { of.items(file, names).into_iter().map(Told::one).collect() };
        }
        if text.is_some() {
            return by_unit();
        }
        let is_of_root = |at: usize| {
            let text = of.of.text(file).unwrap_or_default();
            raw_names::token_at(text, raw_names::path_start(text, at)).is_some_and(|first| matches!(&text[first], "crate" | "self" | "super"))
        };
        // Those that the unit is asked about. That takes longer than to read the text.
        let mut asked = Vec::new();
        let told = of.items_in_builds(file, names).into_iter().enumerate().map(|(number, of)| match of.told {
            // The unit tells nothing of the tests, which have something else there.
            _ if beside == Beside::Crate && of.each.is_some() => None,
            // The library is compiled as it is, and its tests are not.
            told if beside == Beside::Crate && !of.is_for_tests => {
                asked.push(number);
                told.one()
            }
            Told::One(item) => Some(item),
            // Nor does the unit tell which of several things a name is here.
            Told::Several => None,
            Told::Nothing => {
                // The unit is one of another target.
                if beside != Beside::Package || !is_of_root(names[number]) {
                    asked.push(number);
                }
                None
            }
        });
        let mut told: Vec<_> = told.collect();
        if !of_fields {
            asked.retain(|&number| {
                let known = self.in_index(file, names[number]).map(Ok);
                let is_known = known.is_some();
                told[number] = known.or(told[number].take());
                !is_known
            });
        }
        let names: Vec<usize> = asked.iter().map(|&number| names[number]).collect();
        for (number, by_unit) in asked.into_iter().zip(self.targets_by_unit(file, None, (&names, of_fields))) {
            told[number] = by_unit.or(told[number].take());
        }
        told
    }

    /// What the name at the byte `at` of `file` is, one that is known by its text too, when that is still what the index has: no import changed it.
    pub fn in_index(&self, file: &str, at: usize) -> Option<ResolvedDefinition<'a>> {
        let moved = self.files.get(file).filter(|moved| moved.by_text.is_some())?;
        let (line, col) = line_and_col(&moved.now, at);
        let written = moved.now.lines().nth(line as usize)?;
        if moved.changed_imports().is_some_and(|changed| changed.reach_at(written, col, is_member(&moved.now, at))) {
            return None;
        }
        let before = moved.line_before(line).filter(|_| !moved.is_unindexed)?;
        let name = raw_names::of_token(&moved.now[raw_names::token_at(&moved.now, at)?]);
        let is_known = self.ws.is_known_at(&self.ws.resolved_reader_file_ids(file), (before + 1, col), name);
        self.ws.find_definition_at(file, before + 1, col).filter(|_| is_known)
    }

    /// Whether the index has `def` for the name at the byte `at` of `file`, on a line that stayed.
    pub fn is_indexed_as(&self, file: &str, at: usize, def: &ResolvedDefinition<'_>) -> bool {
        let Some(moved) = self.files.get(file).filter(|moved| !moved.is_unindexed) else { return false };
        let (line, col) = line_and_col(&moved.now, at);
        let known = moved.line_before(line).and_then(|before| self.ws.find_definition_at(file, before + 1, col));
        known.is_some_and(|known| self.ws.is_same_declaration(&known, def))
    }

    /// What is between the brackets of the macro calls of `text`, the file `file`.
    pub fn macro_args(&self, file: &str, text: &str) -> MacroArgs {
        match self.by_text(file) {
            Some((of, _)) => MacroArgs::with(text, |name| !of.is_macro_of_std(file, name)),
            None => MacroArgs::of(text),
        }
    }

    /// The same for the file `file` that is parsed already.
    pub fn macro_args_of<'p>(&self, file: &str, parsed: &'p ParsedText) -> &'p MacroArgs {
        parsed.macro_args(|text| self.macro_args(file, text))
    }

    /// The code of `tree`, the file `file`, that macros get which can leave it out: none of the standard library does.
    pub fn in_unknown_calls(&self, file: &str, tree: &SyntaxTree<'_>) -> Vec<Range<usize>> {
        self.by_text(file).map_or_else(Vec::new, |(of, _)| unknown_calls(tree, |name| takes_code(name) && of.is_macro_of_std(file, name)))
    }

    /// The texts, when they tell what `file` declares, and no unit has it.
    pub fn declared_by_text(&self, file: &str) -> Option<ByText<'a, 'a>> {
        self.by_text(file).filter(|(_, beside)| !matches!(beside, Beside::Crate | Beside::Older)).map(|(of, _)| of)
    }

    /// Whether the index has nothing of the package that `file` is in, so that no unit of it tells of a name there.
    pub fn is_by_text_alone(&self, file: &str) -> bool {
        self.by_text(file).is_some_and(|(_, beside)| beside == Beside::Nothing)
    }
}
