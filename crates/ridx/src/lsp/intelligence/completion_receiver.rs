/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a postfix snippet wraps, and an inlined method is called on: the expression before the dot, `tools::One { x: 1 }` of
//! `tools::One { x: 1 }.dbg`. It is read from the syntax tree, so it may hold blocks and start on a line above. In a macro
//! with a syntax of its own it is read from the characters before the dot.

use super::completion_edits::is_ident;
use crate::live::{place_of, with_operators, Place};
use ridx_format::raw_names;
use ridx_syntax::{lex, parse_for_offset, NodeId, SyntaxKind as K, SyntaxTree, TokenKind as T};
use std::ops::Range;

/// The expression before a dot, in bytes of its text.
#[derive(Debug, PartialEq)]
pub(crate) struct Receiver {
    pub range: Range<usize>,
    /// Where the `&`, `*` and `!` before it start, or it does without them.
    pub from: usize,
    pub dot: usize,
    /// A comment stands between it and the dot.
    pub has_comment: bool,
    /// It starts with a struct literal, which no `match` or `if` takes without parentheses.
    pub is_literal: bool,
    /// A method is called in it, or a `?` stands behind a member: it may point into a value made for it.
    pub is_chained: bool,
    /// Where it stands with these.
    pub place: Place,
}

/// The expression whose member is typed at byte `name` of `text`.
pub(crate) fn receiver_of(text: &str, name: usize) -> Option<Receiver> {
    let dot = text[..name].trim_end().strip_suffix('.')?.len();
    // Whatever is typed behind the dot, a keyword or nothing yet, is a name there.
    let named = format!("{}x{}", &text[..name], text[name..].trim_start_matches(is_ident));
    let found = in_tree(named, dot).or_else(|| on_line(text, dot))?;
    // The editor gives each new line the indentation of the first one, which a string of several lines has to have already.
    let indent = indent_at(text, if found.has_comment { dot } else { found.from });
    let mut open = 0;
    let is_whole = lex(&text[found.range.clone()]).iter().filter(|t| !t.is_trivia()).all(|t| {
        match t.kind {
            T::LParen | T::LBracket | T::LBrace => open += 1,
            T::RParen | T::RBracket | T::RBrace => open -= 1,
            _ => {}
        }
        open >= 0 && t.text(&text[found.range.clone()]).split('\n').skip(1).all(|line| line.starts_with(indent))
    });
    (is_whole && open == 0 && !found.range.is_empty()).then_some(found)
}

/// The expression before the dot at the byte `dot` of `text`.
pub(crate) fn before_dot(text: &str, dot: usize) -> Option<Receiver> {
    in_tree(text.to_string(), dot).or_else(|| on_line(text, dot)).filter(|found| !found.range.is_empty())
}

/// The whitespace at the start of the line that has byte `at` of `text`.
pub(super) fn indent_at(text: &str, at: usize) -> &str {
    let line = &text[text[..at].rfind('\n').map_or(0, |end| end + 1)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

fn in_tree(mut text: String, dot: usize) -> Option<Receiver> {
    let mut arguments = 0;
    loop {
        text = {
            let (tree, _) = parse_for_offset(&text, dot as u32);
            let at = tree.covering(dot);
            if matches!(tree.kind(at), K::FieldExpr | K::MethodCallExpr | K::AwaitExpr) && tree.own_tokens(at).any(|(_, t)| t.start as usize == dot) {
                return receiver(&tree, at, dot, arguments);
            }
            let call = std::iter::once(at).chain(tree.ancestors(at)).find(|&n| tree.kind(n) == K::MacroCall)?;
            arguments = tree.range(tree.child(call, K::TokenTree)?).start;
            as_call(&tree, call)?
        };
    }
}

/// The text with the macro call `call` written as a call of a function, for its arguments to be parsed. Everything
/// keeps its place.
fn as_call(tree: &SyntaxTree<'_>, call: NodeId) -> Option<String> {
    let bang = tree.own_tokens(call).find(|(_, t)| t.kind == T::Bang)?.1.range();
    let arguments = tree.range(tree.child(call, K::TokenTree)?);
    let mut text = tree.src.to_string();
    text.replace_range(bang, " ");
    text.replace_range(arguments.start..arguments.start + 1, "(");
    if arguments.len() > 1 && text[..arguments.end].ends_with([')', ']', '}']) {
        text.replace_range(arguments.end - 1..arguments.end, ")");
    }
    Some(text)
}

/// The receiver of the member expression `member`, which is in the arguments of a macro that start at `arguments`.
fn receiver(tree: &SyntaxTree<'_>, member: NodeId, dot: usize, arguments: usize) -> Option<Receiver> {
    let id = tree.children(member).next()?;
    let range = tree.range(id);
    let whole = with_operators(tree, member);
    let is_member = |&n: &NodeId| matches!(tree.kind(n), K::FieldExpr | K::MethodCallExpr | K::AwaitExpr | K::CallExpr | K::IndexExpr | K::TryExpr);
    let links = || std::iter::successors(Some(id), |&n| Some(n).filter(is_member).and_then(|n| tree.children(n).next()));
    let first = links().last()?;
    let is_of_member = |n: NodeId| tree.children(n).next().is_some_and(|inner| matches!(tree.kind(inner), K::FieldExpr | K::MethodCallExpr));
    // A macro's arguments that no call takes, as `vec![0; n]` has them, look like statements of the block around it.
    let block = tree.ancestors(whole).find(|&n| tree.kind(n) == K::BlockExpr).map_or(0, |block| tree.range(block).start);
    let place = Some(place_of(tree, whole)).filter(|&place| place != Place::Statement || block >= arguments);
    Some(Receiver {
        from: tree.range(whole).start,
        dot,
        has_comment: !tree.src[range.end..dot].trim().is_empty(),
        is_literal: tree.kind(first) == K::RecordExpr,
        is_chained: links().any(|n| tree.kind(n) == K::MethodCallExpr || (tree.kind(n) == K::TryExpr && is_of_member(n))),
        place: place.unwrap_or_default(),
        range,
    })
}

/// The receiver by the characters of its line: a path, calls, indexes, a string, a struct literal.
fn on_line(text: &str, dot: usize) -> Option<Receiver> {
    let line = text[..dot].rfind('\n').map_or(0, |at| at + 1);
    let head = text[line..dot].trim_end();
    let chars: Vec<(usize, char)> = head.char_indices().collect();
    let (mut i, mut start, mut is_literal) = (chars.len(), head.len(), false);
    while i > 0 && !is_literal {
        let (b, c) = chars[i - 1];
        let inner_dot = c == '.' && i >= 2 && chars[i - 2].1 != '.' && start < head.len();
        if is_ident(c) || matches!(c, '?' | '!' | '$') || inner_dot || (c == '#' && raw_names::is_raw_at(head, b + 1)) {
            i -= 1;
            start = b;
        } else if c == ':' && i >= 2 && chars[i - 2].1 == ':' {
            i -= 2;
            start = chars[i].0;
        } else if matches!(c, ')' | ']' | '}' | '"' | '\'') {
            i = matching_open(&chars, i - 1)?;
            is_literal = c == '}';
            start = if is_literal { struct_path_start(&head[..chars[i].0])? } else { chars[i].0 };
        } else {
            break;
        }
    }
    // The type arguments before it are a part of its path: `Vec::<u8>::new()`.
    let is_whole = !(head[start..].starts_with("::") && head[..start].ends_with('>'));
    let is_chained = head[start..].contains('.') && head[start..].contains(['(', '?']);
    is_whole.then(|| Receiver { range: line + start..line + head.len(), from: line + start, dot, has_comment: false, is_literal, is_chained, place: Place::Other })
}

/// Where the path of a struct literal starts, given the text up to the literal's `{`: `One` in `One { x: 1 }`, `tools::One`
/// in `tools::One { x: 1 }`. The braces of `match value { … }` and `unsafe { … }` are of no literal.
fn struct_path_start(before: &str) -> Option<usize> {
    let head = before.trim_end();
    let path = raw_names::path_before(head, head.len())?;
    let start = head.len() - path.len();
    let statement = head[..start].rsplit(['{', '}', '(', ',', ';']).next().unwrap_or_default();
    let takes_block = ["if", "match", "while", "for"].iter().any(|word| raw_names::keywords(statement, word).next().is_some());
    (!takes_block && (path == "Self" || !raw_names::is_keyword_in(path, 2024))).then_some(start)
}

/// The index of the bracket or quote opening the one closing at `close`.
fn matching_open(chars: &[(usize, char)], close: usize) -> Option<usize> {
    let c = chars[close].1;
    if c == '"' || c == '\'' {
        return (0..close).rev().find(|&j| chars[j].1 == c && (j == 0 || chars[j - 1].1 != '\\'));
    }
    let open = match c {
        ')' => '(',
        ']' => '[',
        _ => '{',
    };
    let mut depth = 0;
    for j in (0..=close).rev() {
        match chars[j].1 {
            x if x == c => depth += 1,
            x if x == open => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
#[path = "tests/completion_receiver_tests.rs"]
mod tests;
