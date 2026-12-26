/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The fields and variants of a type that have attributes. The parser leaves the body of a struct or an enum as it is.

use super::tok_delim::{comma_clauses, find_matching_delim, next_sig, rfind_sig, skip_vis};
use crate::sema_fn::norm_ident;
use crate::syntax_kind::SyntaxKind as K;
use crate::token::{Token, TokenKind as T};
use crate::tree::{NodeId, SyntaxTree};
use std::ops::Range;

/// A field or a variant that has attributes.
pub struct WithAttributes<'t> {
    /// Its tokens, with those of the attributes.
    all: &'t [Token],
    /// The number of its first token behind the attributes.
    own: usize,
    pub attributes: Vec<&'t [Token]>,
}

impl WithAttributes<'_> {
    /// Its bytes, with those of the attributes.
    pub fn range(&self) -> Range<usize> {
        let is_there = |token: &&Token| !token.is_trivia();
        let (first, last) = (self.all.iter().find(is_there), self.all.iter().rfind(is_there));
        first.zip(last).map_or(0..0, |(first, last)| first.start as usize..last.end as usize)
    }

    /// The byte that it starts at behind the attributes.
    pub fn start(&self) -> usize {
        next_sig(self.all, self.own).map_or(self.range().end, |(_, first)| first.start as usize)
    }

    /// The byte that its name starts at, or its type in a tuple.
    pub fn name(&self) -> usize {
        next_sig(self.all, skip_vis(self.all, self.own)).map_or(self.range().end, |(_, name)| name.start as usize)
    }

    /// Whether `src`, the text that it is in, has a `#[cfg(…)]` there for it.
    pub fn has_cfg(&self, src: &str) -> bool {
        self.attributes.iter().any(|attribute| can_leave_out(src, attribute))
    }
}

/// Whether `attribute` can leave out what it is about: `#[cfg(…)]`, or `#[cfg_attr(…, cfg(…))]`.
pub fn can_leave_out(src: &str, attribute: &[Token]) -> bool {
    let mut names = attribute.iter().filter(|token| !token.is_trivia()).map(|token| norm_ident(token.text(src))).skip(2);
    match names.next() {
        Some("cfg") => true,
        Some("cfg_attr") => names.any(|name| name == "cfg"),
        _ => false,
    }
}

/// The fields and variants of the type `item` that have attributes, a variant before its fields.
pub fn parts_with_attributes<'t>(tree: &'t SyntaxTree<'_>, item: NodeId) -> Vec<WithAttributes<'t>> {
    let mut found = Vec::new();
    if let Some(body) = tree.child(item, K::TokenTree).filter(|_| matches!(tree.kind(item), K::Struct | K::Enum | K::Union)) {
        add_parts(tree.tokens_of(body), tree.kind(item) == K::Enum, &mut found);
    }
    found
}

/// Adds those of `body`, which has its brackets.
fn add_parts<'t>(body: &'t [Token], is_enum: bool, found: &mut Vec<WithAttributes<'t>>) {
    let Some(((open, _), close)) = next_sig(body, 0).zip(rfind_sig(body)).filter(|((open, _), close)| open < close) else { return };
    for all in comma_clauses(&body[open + 1..close], is_enum) {
        let (attributes, own) = attributes_of(all);
        if !attributes.is_empty() {
            found.push(WithAttributes { all, own, attributes });
        }
        // The fields of a variant.
        let inner = all[own..].iter().position(|token| matches!(token.kind, T::LBrace | T::LParen | T::Eq)).map(|at| own + at).filter(|&at| is_enum && all[at].kind != T::Eq);
        if let Some((from, to)) = inner.and_then(|from| Some((from, find_matching_delim(all, from)?))) {
            add_parts(&all[from..=to], false, found);
        }
    }
}

/// The attributes that `clause` starts with, and the number of the token behind them.
fn attributes_of(clause: &[Token]) -> (Vec<&[Token]>, usize) {
    let (mut found, mut at) = (Vec::new(), 0);
    while let Some((hash, _)) = next_sig(clause, at).filter(|(_, token)| token.kind == T::Hash) {
        let Some(close) = next_sig(clause, hash + 1).filter(|(_, token)| token.kind == T::LBracket).and_then(|(open, _)| find_matching_delim(clause, open)) else { break };
        found.push(&clause[hash..=close]);
        at = close + 1;
    }
    (found, at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_and_variants_with_attributes() {
        let text = "struct A { #[a] b: Map<u8, u8>, c: u8, /* */ #[d] #[e(f, g)] pub h: (u8, u8) }\nenum B { #[i] C = 1 << 2, D = f:: <(u8, u8), Vec<u8>>() >> 1, D2 = 0 + <u8 as Of<u8, u8>>::MOST << 1, #[j] E { #[k] l: u8, m: u8 }, F(#[n] pub u8, u8), #[o] G }\n\
                    struct H(#[p] u8, Vec<u8>);\nstruct I { a: [[u8; 1 << 2]; <u8 as Of<u8, u8>>::MOST], #[r] s: [u8; 2 >> 1], #[t] u: Map<u8, u8> }\nfn f() { #[q] g(); }\n";
        let tree = crate::parse(text);
        let parts: Vec<_> = tree.children(tree.root()).flat_map(|item| parts_with_attributes(&tree, item)).collect();
        let shown: Vec<String> =
            parts.iter().map(|part| format!("{} {}{}: {}", part.attributes.len(), &text[part.start()..][..1], &text[part.name()..][..1], &text[part.range()])).collect();
        let expected = [
            "1 bb: #[a] b: Map<u8, u8>",
            "2 ph: #[d] #[e(f, g)] pub h: (u8, u8)",
            "1 CC: #[i] C = 1 << 2",
            "1 EE: #[j] E { #[k] l: u8, m: u8 }",
            "1 ll: #[k] l: u8",
            "1 pu: #[n] pub u8",
            "1 GG: #[o] G",
            "1 uu: #[p] u8",
            "1 ss: #[r] s: [u8; 2 >> 1]",
            "1 uu: #[t] u: Map<u8, u8>",
        ];
        assert_eq!(shown, expected);
        let with_cfg = "struct A { #[serde(cfg)] a: u8, #[b] #[cfg(c)] d: u8, #[cfg_attr(e, cfg(f))] g: u8, #[cfg_attr(h, i)] j: u8, #[r#cfg(k)] l: u8 }";
        let tree = crate::parse(with_cfg);
        let item = tree.children(tree.root()).next().unwrap();
        assert_eq!(parts_with_attributes(&tree, item).iter().map(|part| part.has_cfg(with_cfg)).collect::<Vec<_>>(), [false, true, true, false, true]);
    }
}
