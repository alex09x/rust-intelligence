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

use super::generic_params;
use crate::overlay::macro_args::Argument;
use crate::overlay::DocumentOverlay;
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
}

/// The places of the variable, the type parameter, the lifetime or the label at `line` and `col` of `document`.
pub(in crate::lsp) fn places_in_text(ws: Option<&WorkspaceIndex>, document: &DocumentOverlay, line: u32, col: u32) -> InText {
    let all = variable_places(ws, document, line, col);
    if !all.is_empty() {
        // Each of them leads to the declaration, but one that only the macro knows for a use.
        let declared = all.iter().find_map(|&(line, col, ..)| document.find_definition_at(line, col));
        return InText { declared: declared.map(|found| (found.start_line, found.start_col)), all };
    }
    let Some(found) = generic_params::places(&document.text, document.line_char_col_to_byte(line, col)) else { return InText::default() };
    let start = |place: &Range<usize>| document.byte_to_char_line_col(place.start);
    let span = |place: &Range<usize>| {
        let (line, col) = start(place);
        (line, col, line, col + document.text[place.clone()].chars().count() as u32)
    };
    InText { all: found.all.iter().map(span).collect(), declared: Some(start(&found.declared)) }
}

/// Whether the index has the type of something between the brackets `call` of a macro call: then the macro made code of what is there.
/// One that takes no part in this build, as a log macro that is switched off, left nothing.
fn is_compiled(ws: &WorkspaceIndex, document: &DocumentOverlay, call: &Range<usize>) -> bool {
    let (start, end) = (document.byte_to_char_line_col(call.start), document.byte_to_char_line_col(call.end));
    let mut lines = (start.0..=end.0).filter_map(|line| Some((line, document.map_live_to_compiled(line, 1)?.0)));
    lines.any(|(line, before)| {
        let types = ws.types_in_lines(&document.file_path, before, before);
        types.iter().any(|&((_, col), ..)| (line, col) > start && (line, col) < end)
    })
}

/// The places of the variable at `line` and `col` of `document`, in their order; none when that is no variable. What a macro does with a
/// name in its call the index `ws` knows, where the call was compiled. In new text it is taken for what it looks like.
pub(in crate::lsp) fn variable_places(ws: Option<&WorkspaceIndex>, document: &DocumentOverlay, line: u32, col: u32) -> Vec<Span> {
    let (indexed, compiled) = (OnceCell::new(), RefCell::new(HashMap::new()));
    let before = |byte: usize| {
        let (line, col) = document.byte_to_char_line_col(byte);
        document.map_live_to_compiled(line, col)
    };
    document.local_binding_references(line, col, &|argument: &Argument| {
        let (Some(ws), Some(place)) = (ws, before(argument.name.start)) else { return argument.is_use };
        let files: &Vec<(usize, u32)> = indexed.get_or_init(|| ws.resolved_reader_file_ids(&document.file_path));
        // A macro can make another string of the one it is given. The names in that are where the string starts.
        let start = argument.literal.as_ref().and_then(|literal| before(literal.start));
        let name = raw_names::of_bare(&document.text[argument.name.clone()]);
        if ws.is_variable_at(files, place, &name) || start.is_some_and(|start| ws.is_variable_at(files, start, &name)) {
            return true;
        }
        let is_compiled = |call: &Range<usize>| *compiled.borrow_mut().entry(call.start).or_insert_with(|| is_compiled(ws, document, call));
        argument.is_use && !argument.call.as_ref().is_some_and(is_compiled)
    })
}
