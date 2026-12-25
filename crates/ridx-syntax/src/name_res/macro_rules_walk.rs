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
use std::collections::HashSet;

/// What the bodies of the macro `item` have between their brackets: `(matcher) => { body };`, one for each arm.
pub fn macro_bodies<'t>(tree: &'t SyntaxTree<'_>, item: NodeId) -> Vec<&'t [Token]> {
    let parts: Vec<&[Token]> = tree.children(item).filter(|&part| tree.kind(part) == K::TokenTree).map(|part| tree.tokens_of(part)).collect();
    match parts[..] {
        [arms] => groups(inner(arms)).into_iter().skip(1).step_by(2).collect(),
        // `macro made($x:expr) { body }`
        [_, body] => vec![inner(body)],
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

/// Whether the name behind such a token is one that the code declares.
pub(super) fn declares(before: Option<T>) -> bool {
    matches!(before, Some(T::Fn | T::Struct | T::Enum | T::Trait | T::Type | T::Const | T::Static | T::Mod | T::Let | T::Mut | T::Ref))
}

/// Whether the body of a macro declares a variable `name`, as far as its text tells.
pub fn is_variable_in_macro(body: &[Token], text: &str, name: &str) -> bool {
    variables(body, text).contains(name)
}

/// The variables that `body` declares with `let`, `for` and `mut`, and as the first parameters of closures.
fn variables(body: &[Token], text: &str) -> HashSet<String> {
    let code: Vec<&Token> = body.iter().filter(|token| !token.is_trivia()).collect();
    let is = |at: Option<usize>, kinds: &[T]| at.and_then(|at| code.get(at)).is_some_and(|token| kinds.contains(&token.kind));
    let is_declared = |at: usize| {
        let before = at.checked_sub(1);
        is(before, &[T::Let, T::Mut, T::Ref]) || is(before, &[T::For]) && is(Some(at + 1), &[T::In]) || is(before, &[T::Pipe]) && is(Some(at + 1), &[T::Pipe, T::Comma, T::Colon])
    };
    (0..code.len()).filter(|&at| code[at].kind == T::Ident && is_declared(at)).map(|at| norm_ident(code[at].text(text)).to_string()).collect()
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
    pub(super) fn is_declared_in_macro(&self, before: Option<T>, name: &str) -> bool {
        self.in_macro_rules.as_ref().is_some_and(|own| declares(before) || own.contains(name))
    }
}
