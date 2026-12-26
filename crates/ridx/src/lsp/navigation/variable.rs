/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names whose places are all in the text of one document: variables, with those in the strings that macros format, and the parameters
//! of items (see [`generic_params`](super::generic_params)).

use super::{conditional_lets, generic_params};
use crate::overlay::macro_args::Argument;
use crate::overlay::query::Known;
use crate::overlay::{DocumentOverlay, OverlaySymbol};
use ridx_format::{raw_names, WorkspaceIndex};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::ops::Range;

/// A place in a document: the first line and column, and the last ones.
pub(in crate::lsp) type Span = (u32, u32, u32, u32);

/// The places of such a name, in their order. There are none for another one.
#[derive(Default)]
pub(in crate::lsp) struct InText {
    pub all: Vec<Span>,
    /// Where the one starts that declares it.
    pub declared: Option<(u32, u32)>,
    /// The same of those that other configurations have in its place.
    also_declared: Vec<(u32, u32)>,
}

impl InText {
    pub fn is_declared_at(&self, place: (u32, u32)) -> bool {
        self.declared == Some(place) || self.also_declared.contains(&place)
    }
}

/// The places of the variable, the type parameter, the lifetime or the label at `line` and `col` of `document`.
pub(in crate::lsp) fn places_in_text(ws: Option<&WorkspaceIndex>, document: &DocumentOverlay, line: u32, col: u32) -> InText {
    let all = variable_places(ws, document, line, col);
    if !all.is_empty() {
        // Each of them leads to the declaration, but one that only the macro knows for a use.
        let declared = all.iter().find_map(|&(line, col, ..)| document.find_definition_at(line, col)).map(|found| (found.start_line, found.start_col));
        let (all, also_declared) = with_others(ws, document, all, declared);
        return InText { all, declared, also_declared };
    }
    let Some(found) = generic_params::places(&document.text, document.line_char_col_to_byte(line, col)) else { return InText::default() };
    let start = |place: &Range<usize>| document.byte_to_char_line_col(place.start);
    let span = |place: &Range<usize>| {
        let (line, col) = start(place);
        (line, col, line, col + document.text[place.clone()].chars().count() as u32)
    };
    InText { all: found.all.iter().map(span).collect(), declared: Some(start(&found.declared)), also_declared: Vec::new() }
}

/// `all`, the places of the variable that is `declared` there, with those of the ones that other configurations have in its place, and where these are
/// declared.
fn with_others(ws: Option<&WorkspaceIndex>, document: &DocumentOverlay, mut all: Vec<Span>, declared: Option<(u32, u32)>) -> (Vec<Span>, Vec<(u32, u32)>) {
    let byte = |(line, col): (u32, u32)| document.line_char_col_to_byte(line, col);
    let bytes = |places: &[Span]| -> Vec<usize> { places.iter().map(|&(line, col, ..)| byte((line, col))).collect() };
    let mut also_declared = Vec::new();
    let mut next: Vec<(usize, Vec<usize>)> = declared.map(|declared| (byte(declared), bytes(&all))).into_iter().collect();
    while let Some((declared, places)) = next.pop() {
        for other in conditional_lets::others(&document.text, declared, &places) {
            let (line, col) = document.byte_to_char_line_col(other.at);
            let more = variable_places(ws, document, line, col);
            let declared = more.iter().find_map(|&(line, col, ..)| document.find_definition_at(line, col)).map(|found| (found.start_line, found.start_col));
            let Some(declared) = declared.filter(|&at| !other.value.is_some_and(|value| value.contains(&byte(at)))) else { continue };
            if !more.iter().all(|place| all.contains(place)) {
                also_declared.push(declared);
                next.push((byte(declared), bytes(&more)));
                all.extend(more);
            }
        }
    }
    all.sort_unstable();
    all.dedup();
    (all, also_declared)
}

/// What the index knows of the names in macro calls, where these were compiled. In new text a name is taken for what it looks like.
struct Indexed<'a> {
    ws: Option<&'a WorkspaceIndex>,
    document: &'a DocumentOverlay,
    files: OnceCell<Vec<(usize, u32)>>,
    /// Whether the macro calls, each by its start, made code.
    compiled: RefCell<HashMap<usize, bool>>,
}

impl Indexed<'_> {
    /// The place in the indexed text of what byte `at` is now.
    fn before(&self, at: usize) -> Option<(u32, u32)> {
        let (line, col) = self.document.byte_to_char_line_col(at);
        self.document.map_live_to_compiled(line, col)
    }

    fn files(&self, ws: &WorkspaceIndex) -> &[(usize, u32)] {
        self.files.get_or_init(|| ws.resolved_reader_file_ids(&self.document.file_path))
    }

    /// Whether the index has the type of something between the brackets `call` of a macro call: then the macro made code of what is there.
    /// One that takes no part in this build, as a log macro that is switched off, left nothing.
    fn is_compiled(&self, ws: &WorkspaceIndex, call: &Range<usize>) -> bool {
        let document = self.document;
        let (start, end) = (document.byte_to_char_line_col(call.start), document.byte_to_char_line_col(call.end));
        let mut lines = (start.0..=end.0).filter_map(|line| Some((line, document.map_live_to_compiled(line, 1)?.0)));
        let has_type = |(line, before)| {
            let types = ws.types_in_lines(&document.file_path, before, before);
            types.iter().any(|&((_, col), ..)| (line, col) > start && (line, col) < end)
        };
        *self.compiled.borrow_mut().entry(call.start).or_insert_with(|| lines.any(has_type))
    }
}

impl Known for Indexed<'_> {
    fn is_use(&self, argument: &Argument) -> bool {
        let (Some(ws), Some(place)) = (self.ws, self.before(argument.name.start)) else { return argument.is_use };
        // A macro can make another string of the one it is given. The names in that are where the string starts.
        let start = argument.literal.as_ref().and_then(|literal| self.before(literal.start));
        let name = raw_names::of_bare(&self.document.text[argument.name.clone()]);
        let is_variable = |place| ws.is_variable_at(self.files(ws), place, &name);
        is_variable(place) || start.is_some_and(is_variable) || argument.is_use && !argument.call.as_ref().is_some_and(|call| self.is_compiled(ws, call))
    }

    fn is_declared_in_call(&self, name: &Range<usize>, declared: &OverlaySymbol, is_only: bool) -> bool {
        let (Some(ws), Some(place)) = (self.ws, self.before(name.start)) else { return is_only };
        let word = raw_names::of_token(&self.document.text[name.clone()]);
        match ws.variable_declared_at(self.files(ws), place, word) {
            // The index has the place of the whole pattern: `mut made`.
            Some((line, col)) => self.document.map_live_to_compiled(declared.start_line, declared.start_col).is_some_and(|(of, start)| of == line && col <= start),
            None => is_only && !ws.is_known_at(self.files(ws), place, word),
        }
    }
}

/// The places of the variable at `line` and `col` of `document`, in their order; none when that is no variable. What a macro does with a
/// name in its call the index `ws` knows, where the call was compiled.
pub(in crate::lsp) fn variable_places(ws: Option<&WorkspaceIndex>, document: &DocumentOverlay, line: u32, col: u32) -> Vec<Span> {
    document.local_binding_references(line, col, &Indexed { ws, document, files: OnceCell::new(), compiled: RefCell::default() })
}
