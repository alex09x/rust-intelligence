/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in the bodies of `macro_rules!`. What such a name stands for is up to the code around a call, and the text tells what it is where
//! the macro stands: the same for a path from `$crate`, and mostly for another one.

use super::body_walk::FileResolver;
use super::db::GlobalDefId;
use super::tok_slice_scan::{colon2_after, find_matching_delim, is_colon2, next_sig};
use crate::sema_fn::norm_ident;
use crate::syntax_kind::SyntaxKind as K;
use crate::token::{Token, TokenKind as T};
use crate::tree::{NodeId, SyntaxTree};
use std::collections::HashMap;
use std::ops::Range;

/// What the bodies of the macro `item` have between their brackets: `(matcher) => { body };`, one for each arm.
pub fn macro_bodies<'t>(tree: &'t SyntaxTree<'_>, item: NodeId) -> Vec<&'t [Token]> {
    macro_arms(tree, item).into_iter().map(|(_, body)| body).collect()
}

/// The arms of the macro `item`: what a call has to be, and the body.
pub fn macro_arms<'t>(tree: &'t SyntaxTree<'_>, item: NodeId) -> Vec<(&'t [Token], &'t [Token])> {
    let parts: Vec<&[Token]> = tree.children(item).filter(|&part| tree.kind(part) == K::TokenTree).map(|part| tree.tokens_of(part)).collect();
    match parts[..] {
        [arms] => groups(inner(arms)).as_chunks::<2>().0.iter().map(|&[wanted, body]| (wanted, body)).collect(),
        // `macro made($x:expr) { body }`
        [args, body] => vec![(inner(args), inner(body))],
        _ => Vec::new(),
    }
}

/// What is between the brackets that `tokens` start and end with.
fn inner(tokens: &[Token]) -> &[Token] {
    let Some((open, _)) = next_sig(tokens, 0) else { return &[] };
    let close = find_matching_delim(tokens, open).unwrap_or(tokens.len());
    &tokens[(open + 1).min(close)..close]
}

/// What is between the brackets in `tokens` that are in no others.
fn groups(tokens: &[Token]) -> Vec<&[Token]> {
    let (mut found, mut at) = (Vec::new(), 0);
    while let Some((open, token)) = next_sig(tokens, at) {
        let close = if matches!(token.kind, T::LParen | T::LBracket | T::LBrace) { find_matching_delim(tokens, open) } else { None };
        found.extend(close.map(|close| &tokens[open + 1..close]));
        at = close.unwrap_or(open) + 1;
    }
    found
}

/// The index behind the names that follow `$name` in a path: `$name::made` is an item of what a call gives.
pub(super) fn behind_path(tokens: &[Token], mut at: usize) -> usize {
    while let Some((colon, _)) = next_sig(tokens, at).filter(|&(colon, _)| is_colon2(tokens, colon)) {
        match next_sig(tokens, colon2_after(tokens, colon)) {
            Some((name, token)) if matches!(token.kind, T::Ident | T::RawIdent) => at = name + 1,
            _ => break,
        }
    }
    at
}

/// Whether the name behind such a token is that of an item which the code declares.
fn declares(before: Option<T>) -> bool {
    matches!(before, Some(T::Fn | T::Struct | T::Enum | T::Trait | T::Type | T::Const | T::Static | T::Mod))
}

/// Whether the name `name` at byte `at` stands for a variable that the body of the macro declares, as far as its text tells.
pub fn is_variable_in_macro(body: &[Token], text: &str, name: &str, at: usize) -> bool {
    variables(body, text).has(name, at as u32)
}

/// The variables that a body declares: where each is, and the bytes it is seen in.
#[derive(Default)]
pub(super) struct Variables(HashMap<String, Vec<(u32, Range<u32>)>>);

impl Variables {
    /// Whether the name `name` at byte `at` is one of them.
    fn has(&self, name: &str, at: u32) -> bool {
        self.0.get(name).is_some_and(|all| all.iter().any(|(declared, seen)| at == *declared || seen.contains(&at)))
    }
}

/// Those of `body`: in the patterns of `let` and `for`, of closures and of the arms of a `match`.
fn variables(body: &[Token], text: &str) -> Variables {
    let code = Code { tokens: body.iter().filter(|token| !token.is_trivia()).collect(), text };
    let mut found = Variables::default();
    for at in 0..code.tokens.len() {
        let until = |from: usize, kind: T| code.end(from, |at| code.is(at, kind));
        // The pattern, and where what it declares is seen.
        let (pattern, seen) = match code.tokens[at].kind {
            T::Let => {
                let end = code.end(at + 1, |at| code.is(at, T::Eq) || code.is(at, T::Semi));
                // `if let Some(x) = y && x > 1 {` and `let x = y;`
                let is_condition = [T::If, T::While, T::Amp].into_iter().any(|kind| code.is(at.wrapping_sub(1), kind));
                let is_and = |at| is_condition && code.is(at, T::Amp) && code.is(at + 1, T::Amp);
                let block = until(end, if is_condition { T::LBrace } else { T::Semi });
                let from = code.end(end, |at| at == block || is_and(at));
                (at + 1..end, from..until(block + 1, T::Unknown))
            }
            T::For => {
                let end = code.end(at + 1, |at| code.is(at, T::In) || code.is(at, T::LBrace));
                let from = until(end, T::LBrace);
                (at + 1..if code.is(end, T::In) { end } else { at + 1 }, from..until(from + 1, T::Unknown))
            }
            T::Pipe if code.starts_closure(at) => {
                let end = until(at + 1, T::Pipe);
                (at + 1..end, end..code.end(end + 1, |at| code.is(at, T::Comma) || code.is(at, T::Semi)))
            }
            T::Eq if code.is(at + 1, T::Gt) => {
                let (from, body) = (code.start_of_arm(at), at + 2);
                (from..at, from..if code.is(body, T::LBrace) { until(body + 1, T::Unknown) } else { until(body, T::Comma) })
            }
            _ => continue,
        };
        let byte = |at: usize| code.tokens.get(at).map_or(u32::MAX, |token| token.start);
        for name in code.names_in(pattern) {
            found.0.entry(norm_ident(name.text(text)).to_string()).or_default().push((name.start, byte(seen.start)..byte(seen.end)));
        }
    }
    found
}

/// The tokens of a body but for those between them.
struct Code<'t> {
    tokens: Vec<&'t Token>,
    text: &'t str,
}

impl<'t> Code<'t> {
    fn is(&self, at: usize, kind: T) -> bool {
        self.tokens.get(at).is_some_and(|token| token.kind == kind)
    }

    /// How a token changes the number of brackets around what comes behind it.
    fn depth(&self, at: usize) -> i32 {
        let kind = self.tokens[at].kind;
        i32::from(matches!(kind, T::LParen | T::LBracket | T::LBrace)) - i32::from(matches!(kind, T::RParen | T::RBracket | T::RBrace))
    }

    /// The first token from `at` on that `is_end` holds for and that is in no more brackets than `at`, or the bracket that closes those around.
    fn end(&self, at: usize, is_end: impl Fn(usize) -> bool) -> usize {
        let mut depth = 0;
        for at in at..self.tokens.len() {
            if depth == 0 && is_end(at) {
                return at;
            }
            depth += self.depth(at);
            if depth < 0 {
                return at;
            }
        }
        self.tokens.len()
    }

    /// Whether the `|` at `at` is no operator.
    fn starts_closure(&self, at: usize) -> bool {
        let Some(before) = at.checked_sub(1).map(|before| self.tokens[before]) else { return true };
        // Also behind `=>`.
        matches!(before.kind, T::LParen | T::LBracket | T::LBrace | T::Comma | T::Semi | T::Eq | T::Move | T::Return) || before.kind == T::Gt && self.is(at.wrapping_sub(2), T::Eq)
    }

    /// Where the pattern starts whose arm has the `=>` at `at`.
    fn start_of_arm(&self, at: usize) -> usize {
        let mut depth = 0;
        for at in (0..at).rev() {
            if depth == 0 && matches!(self.tokens[at].kind, T::Comma | T::LBrace | T::RBrace) {
                return at + 1;
            }
            depth -= self.depth(at);
        }
        0
    }

    /// The names that a pattern declares. In braces the one before a `:` is that of a field, and elsewhere a type stands behind it.
    fn names_in(&self, pattern: Range<usize>) -> Vec<&'t Token> {
        let (mut found, mut depth, mut is_type) = (Vec::new(), 0, false);
        for at in pattern {
            let is_path = (self.is(at + 1, T::Colon) && self.is(at + 2, T::Colon)) || (at > 1 && self.is(at - 1, T::Colon) && self.is(at - 2, T::Colon));
            match self.tokens[at].kind {
                // The guard of an arm.
                T::If if depth == 0 => break,
                T::Comma if depth == 0 => is_type = false,
                T::Colon if depth == 0 => is_type = true,
                T::Ident | T::RawIdent if !is_type && !is_path => {
                    let is_other = [T::LParen, T::LBrace, T::Bang].into_iter().any(|kind| self.is(at + 1, kind)) || depth > 0 && self.is(at + 1, T::Colon);
                    let is_given = at > 0 && self.is(at - 1, T::Dollar);
                    let is_lower = norm_ident(self.tokens[at].text(self.text)).starts_with(|first: char| first.is_lowercase() || first == '_');
                    if !is_other && !is_given && is_lower {
                        found.push(self.tokens[at]);
                    }
                }
                _ => {}
            }
            depth += self.depth(at);
        }
        found
    }
}

impl FileResolver<'_, '_> {
    /// Resolves the names in the bodies of the macro `item` that are not declared there.
    pub(super) fn walk_macro_rules_node(&mut self, item: NodeId) {
        for body in macro_bodies(self.st, item) {
            let outside = self.in_macro_rules.replace(variables(body, self.st.src));
            self.walk_macro_tt_slice(body, Some(GlobalDefId::NONE), true);
            self.in_macro_rules = outside;
        }
    }

    /// Whether the name `name` behind `before` is declared in the body of the macro it is in.
    pub(super) fn is_declared_in_macro(&self, before: Option<T>, name: &Token) -> bool {
        self.in_macro_rules.as_ref().is_some_and(|own| declares(before) || own.has(norm_ident(name.text(self.st.src)), name.start))
    }
}
