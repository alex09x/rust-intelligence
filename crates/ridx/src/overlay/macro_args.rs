/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names between the brackets of macro calls, which need not be what they look like. One before `=` names an argument
//! (`println!("{shown}", shown = 1)`), one before `:` a field, and one in the braces of a string is a variable or an item, if the macro
//! formats the string. What a macro does with them the index knows, where the call was compiled. Elsewhere the text has to tell: what the
//! macros of the standard library do is known here, and another one is taken to format its first string.

use super::mapping::strip_leading_whitespace_and_comments;
use ridx_format::raw_names::is_token_of;
use ridx_syntax::{Token, TokenKind as T};
use std::collections::HashSet;
use std::ops::Range;

/// A name between the brackets of a macro call or of an attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argument {
    pub name: Range<usize>,
    /// The string that it is in.
    pub literal: Option<Range<usize>>,
    /// What stands between the brackets of the macro call that it is in, the outermost one. None in an attribute.
    pub call: Option<Range<usize>>,
    /// Whether it is a use of the variable or item with this name, as far as the text tells.
    pub is_use: bool,
}

impl Argument {
    /// Whether it can stand for a variable or an item, as far as `text` tells: a name before a single `:` in a macro call is that of a field.
    pub fn can_be_use(&self, text: &str) -> bool {
        self.is_use && (self.literal.is_some() || !is_label(&text[self.name.end..]))
    }
}

/// Whether the name before `rest` is that of a field, or what has a type or bounds.
pub(crate) fn is_label(rest: &str) -> bool {
    let rest = strip_leading_whitespace_and_comments(rest);
    rest.starts_with(':') && !rest.starts_with("::")
}

/// What the macro calls of a text have between their brackets.
#[derive(Debug, Default)]
pub struct MacroArgs {
    /// The names in strings, and those before `=`, in their order.
    all: Vec<Argument>,
    /// What is between the brackets of each macro call that is in no other.
    calls: Vec<Range<usize>>,
    pub(super) quotes: Vec<Range<usize>>,
}

/// What a macro of the standard library takes.
#[derive(Clone, Copy, PartialEq)]
enum Takes {
    /// A format string as the argument of this number, and behind it the values that the string names.
    Format(usize),
    Expressions,
    /// Something else: `cfg!(unix)`.
    Words,
}

/// What the macro `name` of the standard library takes: `None` for another macro.
fn takes(name: &str) -> Option<Takes> {
    Some(match name {
        "format" | "format_args" | "print" | "println" | "eprint" | "eprintln" | "panic" | "todo" | "unimplemented" | "unreachable" => Takes::Format(0),
        "write" | "writeln" | "assert" | "debug_assert" => Takes::Format(1),
        "assert_eq" | "assert_ne" | "assert_matches" | "debug_assert_eq" | "debug_assert_ne" | "debug_assert_matches" => Takes::Format(2),
        "dbg" | "matches" | "vec" => Takes::Expressions,
        "cfg" | "compile_error" | "concat" | "env" | "include" | "include_bytes" | "include_str" | "option_env" | "stringify" => Takes::Words,
        _ => return None,
    })
}

/// The tokens of a text, without those between them.
struct Tokens<'a> {
    text: &'a str,
    all: Vec<Token>,
    /// The names of macros of the standard library that are those of others here.
    others: HashSet<&'a str>,
    /// Those that this text gives to others, each with the tokens that it has them in.
    given: Vec<(&'a str, Range<usize>)>,
}

impl<'a> Tokens<'a> {
    /// Those of `text`. `is_other`: whether another macro than that of the standard library has a name.
    fn of(text: &'a str, is_other: impl Fn(&str) -> bool) -> Self {
        let all: Vec<Token> = ridx_syntax::lex(text).into_iter().filter(|token| !token.is_trivia()).collect();
        let word = |at: usize| all[at].text(text);
        let called: HashSet<&str> = (1..all.len()).filter(|&at| all[at].kind == T::Bang).map(|at| word(at - 1)).filter(|name| takes(name).is_some()).collect();
        // `macro_rules! vec { … }` gives the name to what follows it in the braces around it, and `use std::stringify as vec;` to all in them.
        let is_declared = |at: usize| at > 1 && all[at - 1].kind == T::Bang && word(at - 2) == "macro_rules";
        let import = |at: usize| {
            let is_renamed = at > 1 && all[at - 1].kind == T::As && word(at - 2) != word(at);
            (0..at).rev().take_while(|&before| is_renamed && all[before].kind != T::Semi).find(|&before| all[before].kind == T::Use)
        };
        let places = (0..all.len()).filter(|&at| called.contains(word(at))).filter_map(|at| Some((at, if is_declared(at) { at } else { import(at)? })));
        let places: Vec<(usize, usize)> = places.collect();
        let others = called.into_iter().filter(|name| is_other(name)).collect();
        let mut tokens = Self { text, all, others, given: Vec::new() };
        for (at, from) in places {
            let around = tokens.braces_around(from);
            let start = if from == at { at } else { around.start };
            tokens.given.push((tokens.all[at].text(text), start..around.end));
        }
        tokens
    }

    /// The tokens in the innermost braces around the one at `i`, all when there are none.
    fn braces_around(&self, i: usize) -> Range<usize> {
        let mut depth = 0;
        let open = (0..i).rev().find(|&at| {
            match self.all[at].kind {
                T::RBrace => depth += 1,
                T::LBrace => depth -= 1,
                _ => {}
            }
            depth < 0
        });
        open.map_or(0..self.all.len(), |open| open + 1..self.closing(open))
    }

    /// Whether the macro called by its name alone at `i` is another one than that of the standard library.
    fn is_other(&self, i: usize) -> bool {
        let name = self.all[i].text(self.text);
        self.others.contains(name) || self.given.iter().any(|(given, there)| *given == name && there.contains(&i))
    }

    fn is(&self, i: usize, kind: T) -> bool {
        self.all.get(i).is_some_and(|token| token.kind == kind)
    }

    fn is_open(&self, i: usize) -> bool {
        self.all.get(i).is_some_and(|token| matches!(token.kind, T::LParen | T::LBracket | T::LBrace))
    }

    fn is_string(&self, i: usize) -> bool {
        self.is(i, T::Str) || self.is(i, T::RawStr)
    }

    fn is_name(&self, i: usize) -> bool {
        self.all.get(i).is_some_and(|token| matches!(token.kind, T::Ident | T::RawIdent) || token.kind.is_keyword())
    }

    /// Whether `=` follows the name at `i`, and not `==` or `=>`.
    fn is_given(&self, i: usize) -> bool {
        let goes_on = |next: &Token| matches!(next.kind, T::Eq | T::Gt) && next.range().start == self.all[i + 1].range().end;
        self.is_name(i) && self.is(i + 1, T::Eq) && !self.all.get(i + 2).is_some_and(goes_on)
    }

    /// The last name of `user.id`, whose first one is at `i`.
    fn last_behind_dots(&self, mut i: usize) -> usize {
        while self.is(i + 1, T::Dot) && self.is_name(i + 2) {
            i += 2;
        }
        i
    }

    /// The bytes from the token `from` to the one before `to`.
    fn range(&self, from: usize, to: usize) -> Range<usize> {
        self.all[from].range().start..self.all[to - 1].range().end
    }

    /// The index of the bracket that closes the one at `open`, or the end of the text while there is none.
    fn closing(&self, open: usize) -> usize {
        let mut depth = 0;
        for (i, token) in self.all.iter().enumerate().skip(open) {
            match token.kind {
                T::LParen | T::LBracket | T::LBrace => depth += 1,
                T::RParen | T::RBracket | T::RBrace => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return i;
            }
        }
        self.all.len()
    }

    /// The index of the `>` that closes the `<` at `open`, if both are around the arguments of a path: `check::<A, B>`.
    fn closing_angle(&self, open: usize) -> Option<usize> {
        let is_behind_colons = open > 1 && self.is(open - 1, T::Colon) && self.is(open - 2, T::Colon);
        let (mut depth, mut i) = (0, open);
        while is_behind_colons && i < self.all.len() {
            match self.all[i].kind {
                T::Lt => depth += 1,
                // `Fn() -> A`
                T::Gt if !self.is(i - 1, T::Minus) => depth -= 1,
                T::LParen | T::LBracket | T::LBrace => i = self.closing(i),
                T::RParen | T::RBracket | T::RBrace | T::Semi => return None,
                _ => {}
            }
            if depth == 0 {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// The parts of what stands behind the bracket at `open`, between the commas that are in no other brackets.
    fn arguments(&self, open: usize) -> Vec<Range<usize>> {
        let end = self.closing(open);
        let (mut all, mut start, mut i) = (Vec::new(), open + 1, open + 1);
        while i < end {
            if self.is_open(i) {
                i = self.closing(i).min(end);
            } else if let Some(close) = self.is(i, T::Lt).then(|| self.closing_angle(i)).flatten() {
                i = close.min(end);
            } else if self.is(i, T::Comma) {
                all.push(start..i);
                start = i + 1;
            }
            i += 1;
        }
        all.push(start..end);
        all
    }

    /// The conditions of the `cfg(…)` or the `cfg_attr(…, …)` that is all there is in `attribute`. The names in them are no variables.
    fn flags(&self, attribute: &Range<usize>) -> Vec<Range<usize>> {
        let Some(name) = attribute.clone().next().filter(|&at| self.is(at + 1, T::LParen)) else { return Vec::new() };
        match self.all[name].text(self.text) {
            "cfg" => vec![attribute.clone()],
            "cfg_attr" => {
                let parts = self.arguments(name + 1);
                let behind = parts[1..].iter().filter(|part| !part.is_empty()).flat_map(|part| self.flags(part));
                std::iter::once(name..parts[0].end).chain(behind).collect()
            }
            _ => Vec::new(),
        }
    }

    /// What the macro called by its name at `i` takes, if it is one of the standard library.
    fn takes(&self, i: usize) -> Option<Takes> {
        let of = if i > 0 && self.is(i - 1, T::Colon) { (0..i).rev().find(|&at| !self.is(at, T::Colon)) } else { None };
        let is_std = of.is_none_or(|of| matches!(self.all[of].text(self.text), "std" | "core" | "alloc"));
        takes(self.all[i].text(self.text)).filter(|_| if of.is_some() { is_std } else { !self.is_other(i) })
    }

    /// The names that the call of the macro at `i` has in its strings and before `=`, and all in one that takes words. `call` is the outermost
    /// one around it.
    fn of_call(&self, i: usize, call: &Range<usize>) -> Vec<Argument> {
        let (takes, arguments) = (self.takes(i), self.arguments(i + 2));
        let argument = |name: Range<usize>, literal: Option<Range<usize>>, is_use: bool| Argument { name, literal, call: Some(call.clone()), is_use };
        if takes == Some(Takes::Words) {
            let names = (i + 3..self.closing(i + 2)).filter(|&at| self.is_name(at));
            return names.map(|at| argument(self.all[at].range(), None, false)).collect();
        }
        let given = |last: usize, part: &Range<usize>| self.is_given(last).then(|| self.all[part.start].range());
        let named: Vec<(usize, Range<usize>)> = arguments.iter().enumerate().filter_map(|(number, part)| Some((number, given(part.start, part)?))).collect();
        // The values stand behind the string that names them.
        let is_label = |number: usize| match takes {
            Some(Takes::Format(string)) => number > string,
            Some(_) => false,
            None => true,
        };
        let mut found: Vec<Argument> = named.iter().map(|(number, name)| argument(name.clone(), None, !is_label(*number))).collect();
        if takes.is_none() {
            let dotted = arguments.iter().map(|part| (self.last_behind_dots(part.start), part)).filter(|(last, part)| *last > part.start);
            found.extend(dotted.filter_map(|(last, part)| given(last, part)).map(|name| argument(name, None, false)));
        }
        let strings: Vec<(usize, Range<usize>)> =
            arguments.iter().enumerate().filter(|(_, part)| part.len() == 1 && self.is_string(part.start)).map(|(number, part)| (number, self.all[part.start].range())).collect();
        for (number, string) in &strings {
            let is_formatted = match takes {
                Some(Takes::Format(format)) => *number == format,
                Some(_) => false,
                None => *number == strings[0].0,
            };
            let is_given = |name: &Range<usize>| named.iter().any(|(at, given)| at > number && is_token_of(&self.text[given.clone()], &self.text[name.clone()]));
            for name in ridx_format::format_string::names(&self.text[string.clone()]) {
                let name = string.start + name.start..string.start + name.end;
                let is_use = is_formatted && !is_given(&name);
                found.push(argument(name, Some(string.clone()), is_use));
            }
        }
        found
    }
}

impl MacroArgs {
    pub fn of(text: &str) -> Self {
        Self::with(text, |_| false)
    }

    /// The same. `is_other`: whether `text` has a name, one of a macro of the standard library, for another one.
    pub fn with(text: &str, is_other: impl Fn(&str) -> bool) -> Self {
        let tokens = Tokens::of(text, is_other);
        let mut found = Self::default();
        // Where the last macro call ends that takes words: one in it is never made.
        let mut words = 0;
        for i in 0..tokens.all.len() {
            if i < words {
                continue;
            }
            if tokens.is(i, T::Hash) {
                let open = if tokens.is(i + 1, T::Bang) { i + 2 } else { i + 1 };
                let names = if tokens.is(open, T::LBracket) { open + 1..tokens.closing(open) } else { 0..0 };
                let flags = tokens.flags(&names);
                let names = names.filter(|&at| {
                    flags.iter().any(|flags| flags.contains(&at)) && tokens.is_name(at) || tokens.is_given(at) && (tokens.is(at - 1, T::Comma) || tokens.is_open(at - 1))
                });
                found.all.extend(names.map(|at| Argument { name: tokens.all[at].range(), literal: None, call: None, is_use: false }));
            } else if tokens.is_name(i) && tokens.is(i + 1, T::Bang) && tokens.is_open(i + 2) {
                if matches!(tokens.all[i].text(text), "quote" | "quote_spanned" | "parse_quote" | "parse_quote_spanned") {
                    found.quotes.push(tokens.range(i + 2, tokens.closing(i + 2)));
                }
                let call = found.call_around(tokens.all[i].range().start).cloned().unwrap_or_else(|| {
                    found.calls.push(tokens.range(i + 2, tokens.closing(i + 2)));
                    found.calls[found.calls.len() - 1].clone()
                });
                found.all.extend(tokens.of_call(i, &call));
                if tokens.takes(i) == Some(Takes::Words) {
                    words = tokens.closing(i + 2);
                }
            }
        }
        // What the outer one of two calls says of a name comes first.
        found.all.sort_by_key(|argument| argument.name.start);
        found.all.dedup_by_key(|argument| argument.name.start);
        found
    }

    /// The outermost macro call that byte `at` is in.
    fn call_around(&self, at: usize) -> Option<&Range<usize>> {
        self.calls.get(self.calls.partition_point(|call| call.end <= at)).filter(|call| call.contains(&at))
    }

    /// The names in strings that macros can format.
    pub fn in_strings(&self) -> impl Iterator<Item = &Argument> {
        self.all.iter().filter(|argument| argument.literal.is_some())
    }

    /// `text` with the names that strings use in place of these strings, at the same bytes: `f!("{a} {b:?}")` is `f!(  a,  b    )`.
    pub fn without_strings(&self, text: &str) -> String {
        let mut bytes = text.as_bytes().to_vec();
        let mut last: Option<&Argument> = None;
        for argument in self.in_strings().filter(|argument| argument.is_use) {
            let literal = argument.literal.clone().unwrap_or_default();
            if last.is_some_and(|last| last.literal == argument.literal) {
                last.into_iter().for_each(|last| bytes[last.name.end] = b',');
            } else {
                bytes[literal].iter_mut().filter(|byte| **byte != b'\n').for_each(|byte| *byte = b' ');
            }
            bytes[argument.name.clone()].copy_from_slice(&text.as_bytes()[argument.name.clone()]);
            last = Some(argument);
        }
        String::from_utf8(bytes).unwrap_or_else(|_| text.to_string())
    }

    /// What the name at the bytes `name` is in a macro call, or in an attribute before `=`. None in no such place.
    pub fn at(&self, name: &Range<usize>) -> Option<Argument> {
        if let Ok(found) = self.all.binary_search_by_key(&name.start, |argument| argument.name.start) {
            return Some(self.all[found].clone());
        }
        let call = self.call_around(name.start)?.clone();
        Some(Argument { name: name.clone(), literal: None, call: Some(call), is_use: true })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names in strings, and with a `=` those before one: `+` before a use, `-` before another name.
    fn names(text: &str) -> String {
        let found = MacroArgs::of(text);
        let say = |argument: &Argument| {
            let (sign, name) = (if argument.is_use { "+" } else { "-" }, &text[argument.name.clone()]);
            format!("{sign}{name}{}", if argument.literal.is_some() { "" } else { "=" })
        };
        found.all.iter().map(say).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn the_arguments_of_macros() {
        for (text, expected) in [
            ("println!(\"{a} {b:?} {:c$}\", 1);", "+a +b +c"),
            ("println!(\"{a} {b}\", b = a + 1, c = 2);", "+a -b -b= -c="),
            ("println!(\"{type}\", r#type = 1);", "-type -r#type="),
            ("write!(out, \"{a}\", )?; writeln!(\"{a}\", \"{b}\");", "+a -a +b"),
            ("assert!(a == b, \"{a}\"); assert_eq!(\"{a}\", b, r#\"{c}\"#);", "+a -a +c"),
            ("concat!(\"{a}\"); vec![\"{a}\"]; dbg!(a = 1); cfg!(a = \"{b}\"); stringify!(b);", "-a +a= -a= -b="),
            ("stringify!(println!(\"{a}\", b = 1)); println!(\"{a}\");", "-println= -b= +a"),
            ("assert!(f::<A, B>(), \"{a}\"); assert!(a < b, \"{a}\", c > d); write!(f::<fn() -> A, [B; 2]>(), \"{a}\");", "+a +a +a"),
            ("info!(target: \"{a}\", \"{b}\"); info!(\"{a}\", \"{b}\"); log::info!{ \"{a}\" }", "+b +a -b +a"),
            ("info!(a = 1, \"{a} {b}\", b = 2);", "-a= +a -b -b="),
            ("info!(a.b.c = 1, d.e == f, g.h = %i, \"{a}\"); assert!(a.b = 1);", "-a= -g= +a"),
            ("std::println!(\"{a}\"); defmt::println!(\"{a}\"); alloc::fmt::format!(\"{a}\");", "+a +a +a"),
            ("format!(\"{a}\", f(b = 1, \"{c}\"), c == d, e => 1, g = \"{h}\");", "+a -g="),
            ("format!(\"{}\", format!(\"{a} {b}\", a = 1));", "-a +b -a="),
            ("quote! { format!(\"{a}\"); info!(\"{b}\", c = 1); }", "+a +b -c="),
            ("#[serde(rename = \"{a}\", default)] #![doc = \"x\"] struct S;", "-rename= -doc="),
            ("#[cfg(any(a, b = \"c\"))] #[cfg_attr(not(d), e(f), g = 1)] #[h(i)] struct S;", "-cfg= -any= -a= -b= -cfg_attr= -not= -d= -g="),
            ("#[cfg_attr(a, b(c), cfg(d), cfg_attr(e, cfg(f)),)] struct S;", "-cfg_attr= -a= -cfg= -d= -cfg_attr= -e= -cfg= -f="),
            ("let x = \"{a}\"; f(\"{a}\"); a = 1; macro_rules! m { ($a:tt) => {} }", ""),
            ("macro_rules! stringify { ($e:expr) => { $e } } stringify!(b); std::stringify!(c); concat!(d);", "-c= -d="),
            ("use std::stringify as concat; concat!(b); use std::vec as vec; stringify!(c);", "-c="),
            ("stringify!(b); mod m { macro_rules! stringify { ($e:expr) => { $e } } stringify!(c); } stringify!(d);", "-b= -d="),
            ("mod m { concat!(b); use std::{vec, stringify as vec}; vec!(c = 1); { vec!(d = 1); } } fn f() { g(1 as u8 as vec); vec!(e = 1); }", "-b= -c= -d= +e="),
            ("println!(\"{a}", ""),
            ("println!(\"{a}\"", "+a"),
            ("println!(", ""),
            ("# x! { a = 1", "-a="),
        ] {
            assert_eq!(names(text), expected, "{text}");
        }
    }

    /// Text is read while it is typed.
    #[test]
    fn no_text_makes_it_panic() {
        let parts = ["f!(", "f!{", "write!(", "stringify![", ")", "]", "}", "\"", "{a}", "{", "é", "a", " = ", "=", ":", "::", "<", ">", ",", "#[", "r#\"", "//", "\n", ".", "'"];
        let mut state = 7u32;
        for _ in 0..60_000 {
            let mut text = String::new();
            for _ in 0..3 + state % 12 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                text.push_str(parts[(state >> 8) as usize % parts.len()]);
            }
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let found = MacroArgs::of(&text);
            assert_eq!(found.without_strings(&text).len(), text.len(), "{text}");
            assert!(found.all.iter().all(|argument| text.get(argument.name.clone()).is_some_and(|name| !name.is_empty())), "{text}");
        }
    }

    #[test]
    fn the_names_in_place_of_their_strings() {
        for (text, expected) in [
            ("println!(\"é {a} {b:?}\n{a:c$}\", x);", "println!(     a,  b,  \n a,c   , x);"),
            ("println!(\"{a}\", a = 1); let b = \"{b}\"; f(\"é\");", "println!(\"{a}\", a = 1); let b = \"{b}\"; f(\"é\");"),
            ("info!(r#\"{a}\"#, b);", "info!(    a   , b);"),
        ] {
            assert_eq!(MacroArgs::of(text).without_strings(text), expected);
        }
    }

    #[test]
    fn the_call_that_a_name_is_in() {
        let text = "a(b); info!(a, format!(\"{b}\", c)); vec![a, m!(b)]; m! { a";
        let found = MacroArgs::of(text);
        let called = |(at, name): (usize, &str)| {
            let call = found.at(&(at..at + name.len())).and_then(|argument| argument.call);
            call.map_or("-", |call| text[..call.start].trim_end_matches(['!', ' ']).rsplit(' ').next().unwrap())
        };
        let of = |name| text.match_indices(name).map(called).collect::<Vec<_>>().join(" ");
        assert_eq!(of("a"), "- info info vec m");
        assert_eq!(of("b"), "- info vec");
    }
}
