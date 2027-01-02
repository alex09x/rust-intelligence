/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Names written with `r#`, and what the index calls them.
//!
//! A name that is a keyword in every edition is `r#type` in every source, in what the compiler prints and in the index.
//! Five names are keywords in some editions only: a crate of edition 2024 has to write `r#gen` for an item that a crate
//! of edition 2021 calls `gen`, and the compiler prints a path by the edition of the crate it compiles. An index serves
//! crates of all editions, so it holds these names plain, `old::gen::make`. Any other name may be written `r#made` as
//! well and is `made`.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Range;

/// The names that are keywords in some editions, each with the first of them.
const SINCE: [(&str, u16); 5] = [("async", 2018), ("await", 2018), ("dyn", 2018), ("try", 2018), ("gen", 2024)];

/// The keywords of every edition.
#[rustfmt::skip]
const ALWAYS: [&str; 47] = [
    "Self", "abstract", "as", "become", "box", "break", "const", "continue", "crate", "do", "else", "enum", "extern", "false", "final", "fn",
    "for", "if", "impl", "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref", "return", "self",
    "static", "struct", "super", "trait", "true", "type", "typeof", "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

/// Whether `name` is a keyword in every edition.
fn is_always_keyword(name: &str) -> bool {
    ALWAYS.binary_search(&name).is_ok()
}

/// Whether `name` is a keyword in `edition`, so that an item called so is `r#name` there.
pub fn is_keyword_in(name: &str, edition: u16) -> bool {
    is_always_keyword(name) || SINCE.iter().any(|&(word, since)| word == name && edition >= since)
}

/// Whether `name` is a keyword in some editions only.
pub fn depends_on_edition(name: &str) -> bool {
    SINCE.iter().any(|&(word, _)| word == name)
}

/// Whether `word`, a keyword of the newer editions, is an ordinary name in a source of an edition: `async` in 2015.
pub fn is_name_in(word: &str, edition: impl FnOnce() -> u16) -> bool {
    depends_on_edition(word) && !is_keyword_in(word, edition())
}

/// Whether an item can have the name `word` only as `r#word`, in every edition.
fn only_raw(word: &str) -> bool {
    is_always_keyword(word) && !matches!(word, "Self" | "self" | "super" | "crate")
}

fn in_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn starts_name(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

/// Whether the `0` of `{:0width$}` ends what is before a name that ends before `rest`: it says to fill with zeros, and is no part of it.
fn is_zero_fill(before: &str, rest: &str) -> bool {
    rest.starts_with('$') && before.strip_suffix('0').is_some_and(|before| !before.ends_with(in_name))
}

/// The identifiers of `text`, each with the `r#` it is written with; numbers and lifetimes are none.
pub fn tokens(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut from = 0;
    std::iter::from_fn(move || loop {
        let start = from + text[from..].find(in_name)?;
        let name = if text[start..].starts_with("r#") && text[start + "r#".len()..].starts_with(starts_name) { start + "r#".len() } else { start };
        from = text.len() - text[name..].trim_start_matches(in_name).len();
        if text[start..].starts_with(starts_name) && !text[..start].ends_with('\'') {
            return Some(start..from);
        }
    })
}

/// How the compiler, the test harness and rustdoc print the name `token` in a crate of an edition, which is asked for
/// only where the name depends on it: with `r#` where it is a keyword there.
pub fn printed(token: &str, edition: impl FnOnce() -> u16) -> Cow<'_, str> {
    let word = token.strip_prefix("r#").unwrap_or(token);
    let raw = only_raw(word) || (depends_on_edition(word) && is_keyword_in(word, edition()));
    if raw {
        Cow::Owned(format!("r#{word}"))
    } else {
        Cow::Borrowed(word)
    }
}

/// Whether a `r#` that belongs to the name at `start` of `text` stands before it.
pub fn is_raw_at(text: &str, start: usize) -> bool {
    text[..start].strip_suffix("r#").is_some_and(|before| !before.ends_with(|c| in_name(c) || c == '\'')) && text[start..].starts_with(starts_name)
}

/// What the index calls the item that a source text names by the identifier `token`: `r#gen` and `r#made` are `gen` and
/// `made`, `r#type` keeps its `r#`.
pub fn of_token(token: &str) -> &str {
    token.strip_prefix("r#").filter(|name| !is_always_keyword(name)).unwrap_or(token)
}

/// Whether the identifier `token` of a source text is the name `name` of the index: `gen` and `r#gen` are `gen`, only
/// `r#type` is `r#type`, which some tables of the index hold as `type`.
pub fn is_token_of(token: &str, name: &str) -> bool {
    let word = name.strip_prefix("r#").unwrap_or(name);
    token.strip_prefix("r#").unwrap_or(token) == word && (!only_raw(word) || token.len() > word.len())
}

/// Whether an identifier of `width` characters can be the name `name` of the index: as wide as it, or two wider when it
/// is a name that has to be written with `r#`.
pub fn is_width_of(width: usize, name: &str) -> bool {
    let word = name.strip_prefix("r#").unwrap_or(name);
    let chars = word.chars().count();
    width == chars || (width == chars + 2 && is_keyword_in(word, 2024))
}

/// Where `text` has the name `name` of the index: all of each identifier, with the `r#` it may be written with.
pub fn places<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
    let word = name.strip_prefix("r#").unwrap_or(name);
    text.match_indices(word).filter_map(move |(at, _)| {
        let start = if is_raw_at(text, at) { at - "r#".len() } else { at };
        let end = at + word.len();
        let is_start = !text[..start].ends_with(|c| in_name(c) || c == '\'') || is_zero_fill(&text[..start], &text[end..]);
        let whole = !word.is_empty() && is_start && !text[end..].starts_with(in_name);
        (whole && is_token_of(&text[start..end], name)).then_some(start..end)
    })
}

/// Whether `text` has one of `names`, each as the index has it. A lifetime is none of them, `'r#gen` neither.
pub fn has_one_of(text: &str, names: &BTreeSet<String>) -> bool {
    let is_one = |name: &str| names.contains(of_token(name));
    // Only the first of several digits can say to fill with zeros, so that none is read twice.
    let first = |&(at, _): &(usize, &str)| !text[..at].ends_with(in_name);
    let filled = |(at, _): (usize, &str)| {
        let end = text.len() - text[at + 1..].trim_start_matches(in_name).len();
        is_zero_fill(&text[..at + 1], &text[end..]) && is_one(&text[at + 1..end])
    };
    !names.is_empty() && (tokens(text).any(|name| is_one(&text[name])) || text.match_indices('0').filter(first).any(filled))
}

/// Whether the keyword `word` stands at byte `at` of `text`: a name written `r#where` is none, nor is the lifetime `'static`.
pub fn is_keyword_at(text: &str, at: usize, word: &str) -> bool {
    let is_whole = text.get(at..).and_then(|rest| rest.strip_prefix(word)).is_some_and(|rest| !rest.starts_with(in_name));
    is_whole && !is_raw_at(text, at) && !text[..at].ends_with(|c| in_name(c) || c == '\'')
}

/// Where `text` has the keyword `word`.
pub fn keywords<'a>(text: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(word).map(|(at, _)| at).filter(move |&at| is_keyword_at(text, at, word))
}

/// The columns, in characters from 1, where `place` of `line` starts and ends.
pub fn columns(line: &str, place: &Range<usize>) -> (u32, u32) {
    let start = line[..place.start].chars().count() as u32 + 1;
    (start, start + line[place.clone()].chars().count() as u32)
}

/// A path, a type or a signature, printed by the compiler or written in a source, as the index holds it: every name in it
/// as [`of_token`] has it.
pub fn plain(text: &str) -> Cow<'_, str> {
    let (mut out, mut copied) = (String::new(), 0);
    for (at, _) in text.match_indices("r#") {
        let start = at + "r#".len();
        if is_raw_at(text, start) && !is_always_keyword(text[start..].split(|c| !in_name(c)).next().unwrap_or_default()) {
            out.push_str(&text[copied..at]);
            copied = start;
        }
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

/// `text` with its names as they are shown: none with `r#`.
pub fn shown(text: &str) -> Cow<'_, str> {
    if text.contains("r#") {
        Cow::Owned(text.replace("r#", ""))
    } else {
        Cow::Borrowed(text)
    }
}

/// A path whose names are written without `r#`, as a link in a doc comment and the name of a module's file have them, as
/// the index holds it: `type::make` is `r#type::make`.
pub fn of_bare(path: &str) -> String {
    let names = path.split("::").map(|name| name.strip_prefix("r#").unwrap_or(name));
    names.map(|name| if only_raw(name) { format!("r#{name}") } else { name.to_string() }).collect::<Vec<_>>().join("::")
}

/// Whether the character at byte `at` of `text` is in an identifier, its `r#` included.
pub fn in_token(text: &str, at: usize) -> bool {
    let c = text[at..].chars().next().unwrap_or(' ');
    in_name(c) || (c == '#' && is_raw_at(text, at + 1))
}

/// The identifier that byte `at` of `text` is in or right behind, with its `r#`.
pub fn token_at(text: &str, at: usize) -> Option<Range<usize>> {
    let start = text[..at].trim_end_matches(in_name).len();
    let end = text.len() - text[at..].trim_start_matches(in_name).len();
    // On the `r` or behind it: the name follows.
    if text[start..end] == *"r" && text[end..].starts_with('#') && is_raw_at(text, end + 1) {
        return Some(start..text.len() - text[end + 1..].trim_start_matches(in_name).len());
    }
    let start = if is_raw_at(text, start) { start - "r#".len() } else { start };
    let is_filled = text[start..end].starts_with('0') && is_zero_fill(&text[..start + 1], &text[end..]);
    let start = start + usize::from(is_filled);
    (start < end && text[start..].starts_with(starts_name)).then_some(start..end)
}

/// Where the path starts that the identifier at byte `at` of `text` ends: at `old` for the `make` of `old::r#gen::make`.
pub fn path_start(text: &str, at: usize) -> usize {
    let mut start = at;
    while let Some(segment) = text[..start].strip_suffix("::").and_then(|before| token_at(before, before.len())) {
        start = segment.start;
    }
    start
}

/// Where the name starts that is being typed at the end of `text`, with its `r#`: nothing may be typed behind that yet.
pub fn typed_start(text: &str) -> usize {
    let start = text.trim_end_matches(in_name).len();
    let before = text[..start].strip_suffix("r#").filter(|before| !before.ends_with(|c| in_name(c) || c == '\''));
    before.map_or(start, str::len)
}

/// The name that is being typed at byte `at` of `text`, with its `r#` and what stands behind `at`; empty where none is.
pub fn typed_at(text: &str, at: usize) -> Range<usize> {
    let name_end = |from: usize| text.len() - text[from..].trim_start_matches(in_name).len();
    let (start, end) = (typed_start(&text[..at]), name_end(at));
    // Before the `r` of a `r#gen` or right behind it.
    let is_r = text[start..end] == *"r" && text[end..].starts_with('#') && is_raw_at(text, end + 1);
    start..if is_r { name_end(end + 1) } else { end }
}

/// The path that ends at byte `at` of `text`, with the `::` it may start with: `::old::r#gen` before a `::make`.
pub fn path_before(text: &str, at: usize) -> Option<&str> {
    let start = path_start(text, token_at(text, at)?.start);
    Some(&text[start - if text[..start].ends_with("::") { "::".len() } else { 0 }..at])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_index_holds_names_of_some_editions_plain() {
        for (printed, held) in [
            ("old::r#gen::make", "old::gen::make"),
            ("r#gen", "gen"),
            ("<old::r#gen::Made as old::r#try::Go<r#async::X>>::r#await", "<old::gen::Made as old::try::Go<async::X>>::await"),
            ("fn(&'a old::r#dyn::T, dyn r#gen::Make) -> r#gen::Made", "fn(&'a old::dyn::T, dyn gen::Make) -> gen::Made"),
            ("r#generic::gen", "generic::gen"),
            // Keywords of every edition, lifetimes and string literals stay.
            ("old::r#type::make", "old::r#type::make"),
            ("Of<'r#gen, r#gen>", "Of<'r#gen, gen>"),
            ("Of<{ r#\"gen\"# }>", "Of<{ r#\"gen\"# }>"),
            ("old::gen::make", "old::gen::make"),
        ] {
            assert_eq!(plain(printed), held, "{printed}");
        }
        assert!(matches!(plain("r#type::X"), Cow::Borrowed(_)));
        for (link, held) in [("gen::make", "gen::make"), ("old::type::Made", "old::r#type::Made"), ("Self::match", "Self::r#match"), ("crate::r#gen::r#fn", "crate::gen::r#fn")] {
            assert_eq!(of_bare(link), held);
        }
    }

    #[test]
    fn test_one_of_many_names_is_found_where_each_is() {
        let names = ["gen", "width", "r#type", "größe", "Self"];
        let all: BTreeSet<String> = names.map(str::to_string).into();
        for text in [
            "gen()",
            "r#gen()",
            "a.gen",
            "generic",
            "regen",
            "'gen",
            "xr#gen",
            "r#type",
            "type",
            "'type",
            "Self",
            "größe",
            "größer",
            "10width",
            "0width",
            "0width$",
            "{:0width$}",
            "{:#0width$x}",
            "{:00width$}",
            "{:0$}",
            "",
            "0",
            "r#",
            "width r#typed",
            "_gen",
            "gen_",
            // This would take minutes if each zero were read to the end of them.
            &"0".repeat(500_000),
        ] {
            assert_eq!(has_one_of(text, &all), names.iter().any(|name| places(text, name).next().is_some()), "{text}");
        }
        assert!(has_one_of("{:0width$}", &all) && !has_one_of("generic 'gen 'r#gen type", &all));
    }

    #[test]
    fn test_a_width_that_is_filled_with_zeros() {
        let text = "{:0width$} {:#0width$x} {:width$} 0width 10width$";
        assert_eq!(places(text, "width").map(|place| place.start).collect::<Vec<_>>(), [3, 15, 26]);
        assert_eq!([2, 3, 7].map(|at| token_at(text, at).map(|name| &text[name])), [Some("width"); 3]);
        assert!([35, 42].into_iter().all(|at| token_at(text, at).is_none()));
    }

    #[test]
    fn test_an_identifier_and_its_path_are_found_from_any_place_in_them() {
        let text = "let made = old::r#gen::make(1u8, r#\"s\"#) + r";
        let token = |needle: &str, at: usize| token_at(text, text.find(needle).unwrap() + at).map(|t| &text[t]);
        assert_eq!([0, 1, 2, 4, 5].map(|at| token("r#gen", at)), [Some("r#gen"); 5]);
        assert_eq!([0, 4].map(|at| token("make", at)), [Some("make"); 2]);
        assert_eq!([token("1u8", 1), token("(1", 1), token("+ r", 0), token("+ r", 3), token("r#\"s", 0)], [None, None, None, Some("r"), Some("r")]);
        let path = |needle: &str| &text[path_start(text, text.find(needle).unwrap())..text.find(needle).unwrap()];
        assert_eq!([path("make("), path("r#gen"), path("old"), path("made")], ["old::r#gen::", "old::", "", ""]);
        let before = |text: &'static str| path_before(text, text.len());
        assert_eq!(["(old::r#gen", "&::old::gen", "<T>::gen", "1", ""].map(before), [Some("old::r#gen"), Some("::old::gen"), Some("::gen"), None, None]);
        let inside: String = text.char_indices().filter(|&(at, _)| in_token(text, at)).map(|(_, c)| c).collect();
        assert_eq!(inside, "letmadeoldr#genmake1u8rsr");
        let typed = |text: &'static str| &text[typed_start(text)..];
        assert_eq!(["x.r#ty", "x.r#", "x.ty", "x.", "r", "bar#ty"].map(typed), ["r#ty", "r#", "ty", "", "r", "ty"]);
        assert_eq!([2, 3, 4, 5, 7].map(|at| &"x.r#gen()"[typed_at("x.r#gen()", at)]), ["r#gen"; 5]);
        assert_eq!([(2, "x."), (2, "x.()"), (1, "r#\"s\"#")].map(|(at, text)| typed_at(text, at)), [2..2, 2..2, 0..1]);
    }

    #[test]
    fn test_the_identifiers_of_a_text_are_whole() {
        let text = "fn r#type(é: &'a r#Kind<'r#gen>, b: 0x1f) { r#\"s\"#; self.r#gen::<1u8>() }";
        let found: Vec<&str> = tokens(text).map(|token| &text[token]).collect();
        assert_eq!(found, ["fn", "r#type", "é", "r#Kind", "b", "r", "s", "self", "r#gen"]);
        assert_eq!([tokens("").count(), tokens("12 'a r").count()], [0, 1]);
    }

    #[test]
    fn test_a_name_is_printed_by_the_edition() {
        let in_edition = |edition| ["gen", "r#gen", "r#async", "type", "r#made", "self"].map(|token| printed(token, || edition).into_owned());
        assert_eq!(in_edition(2024), ["r#gen", "r#gen", "r#async", "r#type", "made", "self"]);
        assert_eq!(in_edition(2018), ["gen", "gen", "r#async", "r#type", "made", "self"]);
        assert_eq!(in_edition(2015), ["gen", "gen", "async", "r#type", "made", "self"]);
        assert_eq!(printed("r#match", || panic!("the edition is not needed")), "r#match");
    }

    #[test]
    fn test_a_token_names_what_the_index_calls_it() {
        for (token, name) in [("r#gen", "gen"), ("gen", "gen"), ("r#made", "made"), ("made", "made"), ("r#type", "r#type"), ("type", "type"), ("r#Self", "r#Self")] {
            assert_eq!(of_token(token), name);
        }
        assert!(ALWAYS.is_sorted() && SINCE.iter().all(|(name, _)| !ALWAYS.contains(name)));
    }

    #[test]
    fn test_a_name_is_found_however_it_is_written() {
        let line = "let é = r#gen::gen(gens, &'gen r#type, r#generic, type_, self.r#gen); type x";
        let found = |name: &str| places(line, name).map(|place| (columns(line, &place), &line[place])).collect::<Vec<_>>();
        assert_eq!(found("gen"), [((9, 14), "r#gen"), ((16, 19), "gen"), ((63, 68), "r#gen")]);
        // A field called `r#type` is `type` in some tables; the keyword `type` never is a name.
        assert_eq!(found("r#type"), [((32, 38), "r#type")]);
        assert_eq!(found("type"), found("r#type"));
        assert_eq!(found("self"), [((58, 62), "self")]);
        assert_eq!([found("generic").len(), found("ge").len(), found("").len()], [1, 0, 0]);
    }

    #[test]
    fn test_a_keyword_is_not_the_name_written_like_it() {
        let text = "fn r#fn(x: &'fn r#type) -> fns where T: r#where::Fn, é: fn(), fn_: _fn, br#fn";
        let found = |word: &str| keywords(text, word).collect::<Vec<_>>();
        let at = |needle: &str| text.find(needle).unwrap();
        assert_eq!(found("fn"), [0, at("fn()"), text.len() - 2]);
        assert_eq!([found("type"), found("where"), found("let")], [vec![], vec![at("where T")], vec![]]);
        assert!(!is_keyword_at(text, at("é") + 1, "é") && !is_keyword_at(text, text.len() + 1, "fn"));
    }

    #[test]
    fn test_a_name_is_a_keyword_from_its_edition_on() {
        let since = |name| [2015, 2018, 2021, 2024].into_iter().find(|&edition| is_keyword_in(name, edition));
        assert_eq!(["async", "await", "dyn", "try", "gen", "type", "r#gen"].map(since), [Some(2018), Some(2018), Some(2018), Some(2018), Some(2024), Some(2015), None]);
        let names_in = |edition| ["async", "gen", "r#async", "type", "made"].map(|word| is_name_in(word, || edition));
        assert_eq!([names_in(2015), names_in(2021), names_in(2024)], [[true, true, false, false, false], [false, true, false, false, false], [false; 5]]);
    }
}
