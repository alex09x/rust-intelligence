/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in a format string: `{name}`, `{name:?}`, and the counts `{:width$}` and `{:.precision$}`. The compiler makes one argument of
//! all places that have a name, and says where the first one is.

use std::ops::Range;

/// The bytes between the quotes of the string `literal`, and whether it is a raw one. None of a byte string or a C string, which no
/// macro formats.
fn inside(literal: &str) -> Option<(Range<usize>, bool)> {
    let hashes = literal.strip_prefix('r').map(|raw| raw.len() - raw.trim_start_matches('#').len());
    let start = hashes.map_or(1, |hashes| hashes + 2);
    let end = literal.len().checked_sub(hashes.map_or(1, |hashes| hashes + 1))?;
    // The last character of one that is not closed yet can have several bytes.
    let is_closed = literal.get(end..).is_some_and(|quote| quote.starts_with('"'));
    let is_quoted = start <= end && is_closed && literal.get(..start).is_some_and(|quote| quote.ends_with('"'));
    is_quoted.then_some((start..end, hashes.is_some()))
}

/// The character that `rest`, what stands behind a backslash, starts with, and how many bytes that is written as. None behind the last
/// one of a line that goes on.
fn escaped(rest: &str) -> (Option<char>, usize) {
    let of = |digits: Option<&str>| digits.and_then(|digits| u32::from_str_radix(&digits.replace('_', ""), 16).ok()).and_then(char::from_u32);
    let first = rest.chars().next();
    match first {
        Some('u') if rest[1..].starts_with('{') && rest.contains('}') => {
            let end = rest.find('}').unwrap_or_default();
            (of(rest.get(2..end)), end + 1)
        }
        Some('x') if rest.get(1..3).is_some() => (of(rest.get(1..3)), 3),
        Some('n' | 'r' | 't') => (Some(' '), 1),
        Some('\n' | '\r') => (None, rest.len() - rest.trim_start().len()),
        Some('\\' | '"' | '\'') => (first, 1),
        _ => (None, first.map_or(0, char::len_utf8)),
    }
}

/// What the string `literal` says: each character, and the bytes that it is written as.
fn characters(literal: &str) -> Vec<(char, Range<usize>)> {
    let Some((text, is_raw)) = inside(literal) else { return Vec::new() };
    let (mut all, mut at) = (Vec::new(), text.start);
    while let Some(c) = literal[at..text.end].chars().next() {
        let (said, length) = if c == '\\' && !is_raw { escaped(&literal[at + 1..text.end]) } else { (Some(c), 0) };
        let end = at + c.len_utf8() + length;
        all.extend(said.map(|said| (said, at..end)));
        at = end;
    }
    all
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphabetic() || c == '_') && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The names in what stands between the braces of one placeholder.
fn names_of(placeholder: &str) -> Vec<Range<usize>> {
    let (argument, spec) = placeholder.split_once(':').unwrap_or((placeholder, ""));
    let mut names = Vec::new();
    let start = argument.len() - argument.trim_start().len();
    if is_name(argument.trim()) {
        names.push(start..start + argument.trim().len());
    }
    // The fill can be any character, when an alignment follows.
    let is_align = |c: &char| matches!(c, '<' | '^' | '>');
    let mut chars = spec.chars();
    let (first, second) = (chars.next(), chars.next());
    let skipped = match (first, second) {
        (Some(fill), Some(align)) if is_align(&align) => fill.len_utf8() + 1,
        (Some(align), _) if is_align(&align) => 1,
        _ => 0,
    };
    let from = placeholder.len() - spec.len();
    let count = |at: usize| {
        let rest = &spec[at..];
        let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
        (at..at + end, rest[end..].starts_with('$'))
    };
    let flags = skipped + spec[skipped..].len() - spec[skipped..].trim_start_matches(['+', '-', '#']).len();
    // `0` alone fills with zeros, and `{:0$}` has the width of the first argument.
    let zero = usize::from(spec[flags..].starts_with('0') && !spec[flags..].starts_with("0$"));
    let (width, has_width) = count(flags + zero);
    let after = if has_width { width.end + 1 } else { width.end };
    let precision = spec[after..].starts_with('.').then(|| count(after + 1)).filter(|(_, is_argument)| *is_argument);
    let counts = has_width.then_some(width).into_iter().chain(precision.map(|(precision, _)| precision));
    names.extend(counts.filter(|count| is_name(&spec[count.clone()])).map(|count| from + count.start..from + count.end));
    names
}

/// Whether the name at the bytes `name` of `text` can be one in a format string. For nearly all names of a text what is next to them tells
/// that they are not.
pub fn can_have(text: &str, name: &Range<usize>) -> bool {
    let before = &text[..name.start];
    // `\x7b` and `\u{7b}` are written for `{`, too.
    before.trim_end_matches(' ').ends_with('{') || before.ends_with(['b', 'B', '}']) || text[name.end..].starts_with('$')
}

/// The names in the string `literal`, a token with its quotes, if a macro formats it: the bytes of each. A name is never written `r#name`
/// there. What is not closed yet is no placeholder.
pub fn names(literal: &str) -> Vec<Range<usize>> {
    if !literal.contains(['{', '\\']) {
        return Vec::new();
    }
    let text = characters(literal);
    let is = |at: usize, c: char| text.get(at).is_some_and(|(said, _)| *said == c);
    let (mut found, mut at) = (Vec::new(), 0);
    while at < text.len() {
        if !is(at, '{') {
            at += 1;
        } else if is(at + 1, '{') {
            at += 2;
        } else {
            // `{:}<5}` fills with `}`.
            let is_fill = |end: usize| is(end - 1, ':') && ['<', '^', '>'].into_iter().any(|align| is(end + 1, align));
            let Some(close) = (at + 1..text.len()).find(|&end| is(end, '}') && !is_fill(end)) else { break };
            let placeholder: String = text[at + 1..close].iter().map(|(said, _)| said).collect();
            let written = |name: Range<usize>| {
                let first = at + 1 + placeholder[..name.start].chars().count();
                let bytes = text[first].1.start..text[first + placeholder[name.clone()].chars().count() - 1].1.end;
                (literal[bytes.clone()] == placeholder[name]).then_some(bytes)
            };
            found.extend(names_of(&placeholder).into_iter().filter_map(written));
            at = close + 1;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{can_have, names};

    /// Text is read while it is typed.
    #[test]
    fn no_text_makes_it_panic() {
        let parts = ["{", "}", "\"", "\\", "a", "é", ":", "$", ".", "r", "#", " ", "\n", "\\u{7b}", "\\x7", "\\u{", "0", "<", "name", "\u{301}"];
        let mut state = 7u32;
        for _ in 0..200_000 {
            let mut literal = String::from("\"");
            for _ in 0..state % 9 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                literal.push_str(parts[(state >> 8) as usize % parts.len()]);
            }
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            for literal in [&literal[..], &literal[1..], &format!("{literal}\"")] {
                assert!(names(literal).into_iter().all(|name| literal.get(name).is_some_and(|name| !name.is_empty())), "{literal}");
            }
        }
    }

    #[test]
    fn what_a_name_in_a_string_stands_between() {
        for (text, expected) in [
            ("\"{name}\"", true),
            ("\"{ name}\"", true),
            ("\"{:name$}\"", true),
            (r#""\x7bname}""#, true),
            (r#""\u{7b}name}""#, true),
            ("f(name)", false),
            ("a + name;", false),
            ("} name", false),
        ] {
            let start = text.find("name").unwrap();
            assert_eq!(can_have(text, &(start..start + 4)), expected, "{text}");
        }
    }

    #[test]
    fn the_names_of_a_format_string() {
        for (literal, expected) in [
            (r#""{name}""#, "name"),
            (r#""a {name:?} {name:#?} {name:>8} {_x}""#, "name name name _x"),
            (r#""{:width$} {:>width$} {:*^width$} {:+width$} {:#0width$x}""#, "width width width width width"),
            (r#""{:.precision$} {:width$.precision$} {name:>width$.precision$e}""#, "precision width precision name width precision"),
            (r#""{} {0} {0:?} {:0$} {:5} {:05} {:.3} {:.*} {:x} {:?} {:1$.2$}""#, ""),
            (r#""{{name}} {{{name}}} {{""#, "name"),
            (r#""{name } { name}""#, "name name"),
            (r#""{:}>width$} {name:}<} {:0width$} {name:}""#, "width name width name"),
            (r#""\u{7b}one\u{7d} \x7btwo\x7d \"{three}\" \\{four} \{five}""#, "one two three four"),
            (r#""\u{7b}\u{7b}name\u{7d}\u{7d} {n\u{61}me} {{\u{7b}name}} \u{ \x7""#, "name"),
            ("\"{name\\\n   :width$} {\\t{\"", "name width"),
            ("r\"{name} \\\"", "name"),
            ("r##\"{name} \"# {other}\"##", "name other"),
            ("\"{é} {größe:é>größe$}\"", "é größe größe"),
            (r#""{name""#, ""),
            ("\"{name} é", ""),
            ("\"{é", ""),
            ("r#\"{name}é", ""),
            ("ré", ""),
            (r#""{name:""#, ""),
            (r#""{a.b} {a b} {1a} {r#type} {a:-<5}""#, "a"),
            (r#"b"{name}""#, ""),
            (r#"c"{name}""#, ""),
            ("'{'", ""),
            ("\"", ""),
            ("", ""),
            ("r", ""),
            ("r#\"", ""),
            ("\"{:", ""),
        ] {
            let found: Vec<&str> = names(literal).into_iter().map(|name| &literal[name]).collect();
            assert_eq!(found.join(" "), expected, "{literal}");
        }
        assert_eq!(names("\"é {a} {:a$}\""), [5..6, 10..11]);
    }
}
