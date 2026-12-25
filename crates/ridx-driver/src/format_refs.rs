/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in the strings that macros format. The compiler makes one argument of `{name} {name:?} {:name$}` and says where the first of
//! them stands, so the others were no reference.

use super::*;
use rustc_lexer::{FrontmatterAllowed, LiteralKind, TokenKind};
use rustc_span::BytePos;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

/// Where a text has strings.
fn strings(text: &str) -> Vec<Range<usize>> {
    let (mut at, mut found) = (0, Vec::new());
    for token in rustc_lexer::tokenize(text, FrontmatterAllowed::Yes) {
        let end = at + token.len as usize;
        if matches!(token.kind, TokenKind::Literal { kind: LiteralKind::Str { .. } | LiteralKind::RawStr { .. }, .. }) {
            found.push(at..end);
        }
        at = end;
    }
    found
}

/// Where the string around the bytes `name` of `text` has that name, too; nothing when they are in no string.
fn others(text: &str, strings: &[Range<usize>], name: Range<usize>) -> Vec<Range<usize>> {
    let literal = strings.get(strings.partition_point(|string| string.end <= name.start)).filter(|string| string.start < name.start);
    let Some(literal) = literal else { return Vec::new() };
    let all = ridx_format::format_string::names(&text[literal.clone()]).into_iter().map(|other| literal.start + other.start..literal.start + other.end);
    let all: Vec<Range<usize>> = all.collect();
    // An argument that is written behind the string can have a name from another macro in it.
    let is_one = all.contains(&name);
    all.into_iter().filter(|other| is_one && *other != name && text[other.clone()] == text[name.clone()]).collect()
}

thread_local! {
    /// The strings of the files that were asked about, by where a file starts.
    static STRINGS: RefCell<HashMap<BytePos, Rc<Vec<Range<usize>>>>> = RefCell::default();
}

/// The other places that have the name at `span` in a string that a macro formats.
pub(crate) fn same_in_string(tcx: TyCtxt<'_>, span: Span) -> Vec<Span> {
    let file = tcx.sess.source_map().lookup_source_file(span.lo());
    let (Some(text), false) = (file.src.as_deref(), span.from_expansion()) else { return Vec::new() };
    let name = file.relative_position(span.lo()).0 as usize..file.relative_position(span.hi()).0 as usize;
    // As nearly all names are in code, no text is read for them.
    if text.get(name.clone()).is_none() || !ridx_format::format_string::can_have(text, &name) {
        return Vec::new();
    }
    let strings = STRINGS.with_borrow_mut(|known| Rc::clone(known.entry(file.start_pos).or_insert_with(|| Rc::new(strings(text)))));
    let at = |byte: usize| span.lo() + BytePos(byte as u32) - BytePos(name.start as u32);
    others(text, &strings, name.clone()).into_iter().map(|other| Span::new(at(other.start), at(other.end), span.ctxt(), None)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_leads_to_the_others_of_its_string() {
        let text = "f!(\"{a} {b:a$}\", b = 1); { a } g!(r#\"{a}\n{a:.a$}\"#, a); \"{a} a\"";
        let strings = strings(text);
        assert_eq!(strings.len(), 3);
        let of = |at: usize| others(text, &strings, at..at + 1).into_iter().map(|other| other.start).collect::<Vec<_>>();
        let places: Vec<usize> = text.match_indices('a').map(|(at, _)| at).collect();
        let expected: [&[usize]; 9] = [&[1], &[0], &[], &[4, 5], &[3, 5], &[3, 4], &[], &[], &[]];
        for (place, others) in places.iter().zip(expected) {
            assert_eq!(of(*place), others.iter().map(|&other| places[other]).collect::<Vec<_>>(), "{}", &text[..*place]);
        }
        assert_eq!(places.len(), expected.len());
    }
}
