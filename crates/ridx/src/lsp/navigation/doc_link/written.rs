/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The links of a doc comment to items, as Markdown has them: `` [`Made::size`] ``, `[the tools](crate::tools::make)`, `[made][Made]` and
//! `[made]: crate::Made` on a line of its own.

use ridx_format::raw_names;
use ridx_syntax::{Token, TokenKind};
use std::ops::Range;

/// What a link says of the item that it names: `struct@Made`, `make()`, `made!`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Any,
    Type,
    Value,
    Macro,
    Primitive,
}

/// The names of a path, as they are written, up to the one that is asked about.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Path {
    pub names: Vec<String>,
    /// It starts with `::`.
    pub is_global: bool,
    pub kind: Kind,
}

/// The doc comment of one item.
pub(super) struct Docs<'t> {
    text: &'t str,
    /// The bytes of the lines, without what makes them a comment.
    lines: Vec<Range<usize>>,
    /// The byte behind it.
    pub end: usize,
    /// It is about what it stands in: `//! …`.
    pub is_inner: bool,
}

/// Whether the comment `text` is documentation, and of what: the item around it, or the next one.
fn doc_kind(kind: TokenKind, text: &str) -> Option<bool> {
    match kind {
        TokenKind::LineComment if text.starts_with("//!") => Some(true),
        TokenKind::LineComment if text.starts_with("///") && !text.starts_with("////") => Some(false),
        TokenKind::BlockComment if text.starts_with("/*!") => Some(true),
        TokenKind::BlockComment if text.starts_with("/**") && !text.starts_with("/***") && text != "/**/" => Some(false),
        _ => None,
    }
}

/// The token behind the attribute that starts with the token `start`, if one does.
fn attribute_behind(tokens: &[Token], start: usize) -> Option<usize> {
    let mut code = (start..tokens.len()).filter(|&at| !tokens[at].is_trivia());
    code.next().filter(|&at| tokens[at].kind == TokenKind::Hash)?;
    let open = code.find(|&at| tokens[at].kind != TokenKind::Bang).filter(|&at| tokens[at].kind == TokenKind::LBracket)?;
    let mut depth = 0;
    let close = (open..tokens.len()).find(|&at| {
        depth += i32::from(tokens[at].kind == TokenKind::LBracket) - i32::from(tokens[at].kind == TokenKind::RBracket);
        depth == 0
    })?;
    Some(close + 1)
}

/// The first token of the attribute that ends before the token `end`, if one does.
fn attribute_before(tokens: &[Token], end: usize) -> Option<usize> {
    if tokens[..end].last().is_none_or(|last| last.kind != TokenKind::RBracket) {
        return None;
    }
    // It can have others in it: `#[made(#[inline])]`.
    let starts = (0..end).rev().filter(|&at| tokens[at].kind == TokenKind::Hash);
    starts.take(16).find(|&start| attribute_behind(tokens, start) == Some(end))
}

impl<'t> Docs<'t> {
    /// The one that byte `at` of `text`, which has the tokens `tokens`, is in.
    pub fn at(text: &'t str, tokens: &[Token], at: usize) -> Option<Self> {
        let of = |token: &Token| doc_kind(token.kind, token.text(text));
        let here = tokens.partition_point(|token| token.start as usize <= at).checked_sub(1)?;
        // At the end of a line comment the next token starts.
        let here = if of(&tokens[here]).is_some() { here } else { here.checked_sub(1).filter(|&before| tokens[before].end as usize == at)? };
        let is_inner = of(&tokens[here])?;
        let is_part = |token: &Token| token.is_trivia() && of(token).is_none_or(|kind| kind == is_inner);
        // An attribute can stand between two comments of one item.
        let (mut first, mut behind) = (here, here);
        while let Some(before) = first.checked_sub(1) {
            let start = if is_part(&tokens[before]) { Some(before) } else { attribute_before(tokens, first) };
            let Some(start) = start else { break };
            first = start;
        }
        while let Some(next) = tokens.get(behind) {
            let end = if is_part(next) { Some(behind + 1) } else { attribute_behind(tokens, behind) };
            let Some(end) = end else { break };
            behind = end;
        }
        let mut lines = Vec::new();
        let mut end = 0;
        for token in tokens[first..behind].iter().filter(|token| of(token).is_some()) {
            let (start, stop) = (token.start as usize + 3, token.end as usize);
            end = stop;
            if token.kind == TokenKind::LineComment {
                lines.push(start..stop);
                continue;
            }
            let mut from = start;
            for line in text[start..stop - 2].split_inclusive('\n') {
                // ` * ` in front of each line is no part of it.
                let shown = line.trim_start();
                let shown = shown.strip_prefix('*').unwrap_or(shown);
                lines.push(from + (line.len() - shown.len())..from + line.trim_end().len().max(line.len() - shown.len()));
                from += line.len();
            }
        }
        Some(Self { text, lines, end, is_inner })
    }

    /// The path that the link at byte `at` leads to: up to the name there, or all of it on the text of a link that has another one.
    pub fn path_at(&self, at: usize) -> Option<Path> {
        let mut fence: Option<&str> = None;
        let mut definitions = Vec::new();
        // The lines of the paragraph around the place, one behind the other: a link can go on in the next line. The byte there, and whether the
        // paragraph has ended.
        let (mut paragraph, mut here) = (String::new(), None::<(usize, bool)>);
        for line in &self.lines {
            let text = &self.text[line.clone()];
            let marker = ["```", "~~~"].into_iter().find(|marker| text.trim_start().starts_with(marker));
            let is_marker = marker.is_some() && (fence.is_none() || fence == marker);
            if is_marker {
                fence = if fence.is_none() { marker } else { None };
            }
            let defined = definition(text).filter(|_| !is_marker && fence.is_none());
            // Examples have no links.
            if is_marker || fence.is_some() || defined.is_some() || text.trim().is_empty() {
                if let Some((_, target)) = defined.as_ref().filter(|_| (line.start..=line.end).contains(&at)) {
                    let place = at - line.start;
                    return parse(&text[target.clone()], (target.start..=target.end).contains(&place).then(|| place - target.start));
                }
                definitions.extend(defined.map(|(label, target)| (&text[label], &text[target])));
                match &mut here {
                    Some((_, is_ended)) => *is_ended = true,
                    None => paragraph.clear(),
                }
                continue;
            }
            if here.is_some_and(|(_, is_ended)| is_ended) {
                continue;
            }
            if (line.start..=line.end).contains(&at) {
                here = Some((paragraph.len() + at - line.start, false));
            }
            paragraph.extend([text, "\n"]);
        }
        let (at, _) = here?;
        let (path, on_it) = link_at(&paragraph, &definitions, at)?;
        parse(path, on_it)
    }
}

/// `[label]: target`, alone in `line`: the bytes of the label and of the target.
fn definition(line: &str) -> Option<(Range<usize>, Range<usize>)> {
    let start = line.len() - line.trim_start().len();
    let label = line[start..].strip_prefix('[').and_then(|rest| rest.find("]:")).filter(|&len| len > 0 && !line[start + 1..start + 1 + len].contains('['))?;
    let rest = &line[start + label + 3..];
    let from = line.len() - rest.trim_start().len();
    let len = line[from..].find(char::is_whitespace).unwrap_or(line.len() - from);
    (len > 0).then_some((start + 1..start + 1 + label, from..from + len))
}

/// Whether two labels are one in Markdown, which looks at no case and takes spaces for one.
fn is_same_label(one: &str, other: &str) -> bool {
    let words = |label: &str| label.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>();
    one == other || words(one) == words(other)
}

/// The path that the link at byte `at` of `text` leads to, and the place on that path if it is there.
fn link_at<'l>(text: &'l str, definitions: &[(&'l str, &'l str)], at: usize) -> Option<(&'l str, Option<usize>)> {
    let line = 0..text.len();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < line.end {
        match bytes[i] {
            b'\\' => i += 1,
            b'`' => {
                let ticks = bytes[i..line.end].iter().take_while(|&&c| c == b'`').count();
                i = text[i + ticks..line.end].find(&text[i..i + ticks]).map_or(line.end, |len| i + 2 * ticks + len);
                continue;
            }
            b'[' => {
                let Some(close) = closing(text, i, line.end) else {
                    i += 1;
                    continue;
                };
                let shown = i + 1..close;
                let defined = |label: &str| definitions.iter().find(|(known, _)| is_same_label(known, label)).map(|(_, target)| *target);
                let behind = |open: u8| (bytes.get(close + 1) == Some(&open) && close + 1 < line.end).then(|| closing(text, close + 1, line.end)).flatten();
                let (end, path, defined) = if let Some(end) = behind(b'(') {
                    // A title can stand behind it: `(crate::made "Made")`.
                    let len = text[close + 2..end].find(char::is_whitespace).unwrap_or(end - close - 2);
                    (end, close + 2..close + 2 + len, None)
                } else if let Some(end) = behind(b'[') {
                    let label = if end == close + 2 { shown } else { close + 2..end };
                    (end, label.clone(), defined(&text[label]))
                } else {
                    (close, shown.clone(), defined(&text[shown]))
                };
                if (i..=end).contains(&at) {
                    return Some(match defined {
                        Some(target) => (target, None),
                        None => (&text[path.clone()], (path.start..=path.end).contains(&at).then(|| at - path.start)),
                    });
                }
                i = end;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The bracket that closes the one at `open`, before `end`. What stands in backticks has none.
fn closing(text: &str, open: usize, end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let (opening, closing) = if bytes[open] == b'(' { (b'(', b')') } else { (b'[', b']') };
    let (mut depth, mut i) = (0, open);
    while i < end {
        match bytes[i] {
            b'`' => i += 1 + text[i + 1..end].find('`')?,
            b'\\' => i += 1,
            c if c == opening => depth += 1,
            c if c == closing => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The path `written`, up to the name at its byte `at`, or all of it. None when it names no item, like a URL.
fn parse(written: &str, at: Option<usize>) -> Option<Path> {
    let mut path = written.trim().trim_matches('`').trim();
    path = path.strip_prefix('<').and_then(|path| path.strip_suffix('>')).unwrap_or(path);
    let mut kind = Kind::Any;
    if let Some((said, rest)) = path.split_once('@') {
        kind = match said {
            "struct" | "enum" | "trait" | "union" | "module" | "mod" | "type" | "tyalias" | "typealias" => Kind::Type,
            "const" | "constant" | "static" | "function" | "fn" | "method" | "value" | "variant" | "field" => Kind::Value,
            "derive" | "macro" | "attr" | "attribute" => Kind::Macro,
            "prim" | "primitive" => Kind::Primitive,
            _ => return None,
        };
        path = rest;
    }
    // `Made#fields`, and not `r#made`.
    let section = path.match_indices('#').find(|&(i, _)| !path[..i].ends_with('r') || !path[..i - 1].is_empty() && !path[..i - 1].ends_with("::"));
    path = section.map_or(path, |(i, _)| &path[..i]);
    if let Some(called) = ["!()", "![]", "!{}", "!"].into_iter().find_map(|end| path.strip_suffix(end)) {
        (path, kind) = (called, Kind::Macro);
    } else if let Some(called) = path.strip_suffix("()") {
        (path, kind) = (called, if kind == Kind::Any { Kind::Value } else { kind });
    }
    let is_global = path.starts_with("::");
    let first = path.as_ptr() as usize - written.as_ptr() as usize;
    let mut names: Vec<Range<usize>> = Vec::new();
    let (mut depth, mut from) = (0, if is_global { 2 } else { 0 });
    let mut add = |bytes: Range<usize>| {
        // `Vec<T>` and `Vec::<T>::new`.
        let name = path[bytes.clone()].split('<').next().unwrap_or_default();
        (!name.is_empty()).then(|| names.push(first + bytes.start..first + bytes.start + name.len()))
    };
    for (i, c) in path.char_indices() {
        match c {
            '<' => depth += 1,
            '>' if !path[..i].ends_with('-') => depth -= 1,
            ':' if depth == 0 && i >= from && path[i..].starts_with("::") => {
                add(from..i);
                from = i + 2;
            }
            _ => {}
        }
    }
    add(from..path.len());
    let text = |bytes: &Range<usize>| &written[bytes.clone()];
    if names.is_empty() || !names.iter().all(|name| raw_names::token_at(text(name), 0).is_some_and(|token| token.len() == name.len())) {
        return None;
    }
    let asked = at.and_then(|at| names.iter().position(|name| (name.start..=name.end).contains(&at))).unwrap_or(names.len() - 1);
    let kind = if asked + 1 == names.len() { kind } else { Kind::Type };
    Some(Path { names: names[..=asked].iter().map(|name| text(name).to_string()).collect(), is_global, kind })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The path at the `|` of the doc comment around it.
    fn path(marked: &str) -> Option<String> {
        let at = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let docs = Docs::at(&text, &ridx_syntax::lex(&text), at)?;
        let path = docs.path_at(at)?;
        let kind = if path.kind == Kind::Any { String::new() } else { format!(" {:?}", path.kind) };
        Some(format!("{}{}{kind}", if path.is_global { "::" } else { "" }, path.names.join("::")))
    }

    #[test]
    fn the_path_of_a_link() {
        for (text, expected) in [
            ("/// See [`tools::ma|ke`].\nfn f() {}", "tools::make"),
            ("/// See [`too|ls::make`].", "tools Type"),
            ("//! [Made::si|ze] and", "Made::size"),
            ("/// [the to|ols](crate::tools::make)", "crate::tools::make"),
            ("/// [the tools](crate::to|ols::make)", "crate::tools Type"),
            ("/// [the tools](crate::tools::ma|ke())", "crate::tools::make Value"),
            ("/// [made][Ma|de]", "Made"),
            ("/// [`ma|de`][Made]", "Made"),
            ("/// [ma|de][]\n///\n/// [made]: crate::Made", "crate::Made"),
            ("/// [ma|de]\n///\n/// [made]: crate::Made", "crate::Made"),
            ("/// [made]\n///\n/// [made]: cra|te::Made", "crate Type"),
            ("/// [ma|de]: crate::Made", "crate::Made"),
            ("/// [`struct@Ma|de`] [x]", "Made Type"),
            ("/// [`fn@ma|de`]", "made Value"),
            ("/// [`ma|de!`]", "made Macro"),
            ("/// [`made!()|`]", "made Macro"),
            ("/// [`prim@st|r`]", "str Primitive"),
            ("/// [`Vec<T|>`] or", "Vec"),
            ("/// [`Vec::<u8>::ne|w`]", "Vec::new"),
            ("/// [`Ve|c::<a::B>::new`]", "Vec Type"),
            ("/// [`::st|d::fs`]", "::std Type"),
            ("/// [`r#ty|pe`] [`crate::type::ma|ke`]", "r#type"),
            ("/// [made](crate::ma|de#fields \"title\")", "crate::made"),
            ("/// `[0]` [ma|de]", "made"),
            ("/// [a [b] `]` c](ma|de)", "made"),
            ("/** See [`Ma|de`]. */", "Made"),
            ("/**\n * See [`Made`]\n * and [`Oth|er`].\n */", "Other"),
            ("/// ```\n/// a\n/// ```\n/// [ma|de]", "made"),
            ("/// One\n#[inline]\n/// [`ma|de`]", "made"),
            ("/// [ma|de]\n#[inline]\n/// [made]: crate::Made\nfn f() {}", "crate::Made"),
            ("/// [made]\n#[cfg(any(a, b = \"]\"))] #[inline]\n/// [made]: cra|te::Made", "crate Type"),
            ("//! [ma|de]\n#![allow(unused)]\n//! [made]: crate::Made", "crate::Made"),
            ("/// [made]: crate::Made\n#[one(#[two] #[three])]\n/// [ma|de]", "crate::Made"),
            ("/// [made]: crate::Made\nstruct A([u8; 2]);\n/// [ma|de]\nstruct B;", "made"),
            ("/// See [the\n/// `ma|de`](crate::made::new) one.", "crate::made::new"),
            ("/// See [the\n/// `made`](crate::ma|de::new) one.", "crate::made Type"),
            ("/// See [th|e\n    /// `made`](crate::made::new)", "crate::made::new"),
            ("/// [one]\n///\n/// See [ma|de].", "made"),
            ("/// See [the\n/// ma|de one\n/// ](crate::made)", "crate::made"),
            ("/// [ma|de][My  Type]\n///\n/// [my type]: crate::Made", "crate::Made"),
        ] {
            assert_eq!(path(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn what_is_no_link_to_an_item() {
        for text in [
            "/// See too|ls.",
            "/// [see](https://exa|mple.com)",
            "/// [se|e](https://example.com/a)",
            "/// [two wo|rds]",
            "/// ```\n/// [ma|de]\n/// ```",
            "/// `[ma|de]`",
            "// [`ma|de`]",
            "//// [`ma|de`]",
            "/* [`ma|de`] */",
            "fn f() { [ma|de] }",
            "/// [`made`] an|d",
            "/// \\[ma|de]",
            "/// [email@exa|mple]",
            "/// [#sec|tion]",
            "/// [made\n///\n/// ma|de](made)",
        ] {
            assert_eq!(path(text), None, "{text}");
        }
    }
}
