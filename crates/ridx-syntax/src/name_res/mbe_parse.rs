/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Declarative `macro_rules!` arm parser (`(pattern) => { template }; ...`) into compact ASTs
//! consumed by [`super::mbe_expand`].

use crate::lexer::lex;
use crate::parser::fragment::Fragment;
use crate::sema_fn::norm_ident;
use crate::token::{Token, TokenKind as T};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Parsed declarative `macro_rules!` definition (`(pattern) => { template }; ...`).
#[derive(Clone, Debug)]
pub struct MacroRulesDef {
    pub(super) arms: Vec<(Vec<PatElem>, Vec<TplElem>)>,
}

#[derive(Clone, Debug)]
pub(super) enum PatElem {
    Lit(String, T),
    Group { open: T, inner: Vec<PatElem> },
    Var { name: String, frag: Fragment },
    Rep { inner: Vec<PatElem>, sep: Option<Separator>, op: RepOp },
}

/// What stands between the repetitions: its text and kind, and the kind of its second half (`=>`).
pub(super) type Separator = (String, T, Option<T>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RepOp {
    ZeroOrMore,
    OneOrMore,
    ZeroOrOne,
}

#[derive(Clone, Debug)]
pub(super) enum TplElem {
    Raw(String),
    CrateKw,
    Var(String),
    Group { open: char, close: char, inner: Vec<TplElem> },
    Rep { inner: Vec<TplElem>, sep: Option<String>, op: RepOp },
}

thread_local! {
    /// The macros parsed last, by their bodies.
    static PARSED: RefCell<Parsed> = RefCell::default();
}
#[derive(Default)]
struct Parsed {
    known: HashMap<Box<str>, Option<Rc<MacroRulesDef>>>,
    bytes: usize,
}
const MAX_PARSED_BYTES: usize = 262_144;

impl MacroRulesDef {
    /// [`Self::parse_body`] of a macro of another crate, whose calls lead to dozens of calls of itself.
    pub fn of_body(raw_body: &str) -> Option<Rc<Self>> {
        PARSED.with_borrow_mut(|parsed| {
            if let Some(known) = parsed.known.get(raw_body) {
                return known.clone();
            }
            if parsed.bytes > MAX_PARSED_BYTES {
                *parsed = Parsed::default();
            }
            parsed.bytes += raw_body.len();
            let def = Self::parse_body(raw_body).map(Rc::new);
            parsed.known.insert(raw_body.into(), def.clone());
            def
        })
    }

    /// Parses a `macro_rules!` body (`{ (pat) => { body }; ... }` or bare `(pat) => { body }; ...`).
    pub fn parse_body(raw_body: &str) -> Option<Self> {
        let toks = lex(raw_body);
        let sig: Vec<Token> = toks.into_iter().filter(|t| !t.is_trivia()).collect();
        let slice = strip_outer_group(&sig);
        let mut arms = Vec::new();
        let mut i = 0;
        while i < slice.len() {
            if slice[i].kind == T::Semi {
                i += 1;
                continue;
            }
            let (pat_inner, next_i) = take_delimited(slice, i)?;
            i = next_i;
            if i + 1 >= slice.len() || slice[i].kind != T::Eq || slice[i + 1].kind != T::Gt {
                return None;
            }
            i += 2;
            let (tpl_inner, next_i2) = take_delimited(slice, i)?;
            i = next_i2;
            if i < slice.len() && slice[i].kind == T::Semi {
                i += 1;
            }
            let pat = parse_pat(raw_body, pat_inner)?;
            let tpl = parse_tpl(raw_body, tpl_inner)?;
            arms.push((pat, tpl));
        }
        (!arms.is_empty()).then_some(Self { arms })
    }
}

pub(super) fn strip_outer_group(sig: &[Token]) -> &[Token] {
    if sig.len() >= 2 && matches!(sig[0].kind, T::LBrace | T::LParen | T::LBracket) {
        if let Some((inner, end)) = take_delimited(sig, 0) {
            if end == sig.len() {
                return inner;
            }
        }
    }
    sig
}

pub(super) fn take_delimited(sig: &[Token], start: usize) -> Option<(&[Token], usize)> {
    let close = matching_close(sig.get(start)?.kind)?;
    let mut depth = 0u32;
    for (off, t) in sig[start..].iter().enumerate() {
        if t.kind == sig[start].kind {
            depth += 1;
        } else if t.kind == close {
            depth -= 1;
            if depth == 0 {
                return Some((&sig[start + 1..start + off], start + off + 1));
            }
        }
    }
    None
}

#[inline]
pub(super) fn matching_close(k: T) -> Option<T> {
    match k {
        T::LParen => Some(T::RParen),
        T::LBracket => Some(T::RBracket),
        T::LBrace => Some(T::RBrace),
        _ => None,
    }
}

fn parse_pat(src: &str, sig: &[Token]) -> Option<Vec<PatElem>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < sig.len() {
        if sig[i].kind == T::Dollar {
            let next = sig.get(i + 1)?;
            if next.kind == T::LParen {
                let (rep_inner, mut after) = take_delimited(sig, i + 1)?;
                let mut sep = None;
                if after < sig.len() && !matches!(sig[after].kind, T::Star | T::Plus | T::Question) {
                    let (stxt, sk1) = (sig[after].text(src).to_string(), sig[after].kind);
                    let joint1 = sig[after].is_joint();
                    after += 1;
                    let sk2 = if joint1 && after < sig.len() && !matches!(sig[after].kind, T::Star | T::Plus | T::Question) {
                        after += 1;
                        Some(sig[after - 1].kind)
                    } else {
                        None
                    };
                    sep = Some((stxt, sk1, sk2));
                }
                let op = match sig.get(after)?.kind {
                    T::Star => RepOp::ZeroOrMore,
                    T::Plus => RepOp::OneOrMore,
                    T::Question => RepOp::ZeroOrOne,
                    _ => return None,
                };
                let mut inner = parse_pat(src, rep_inner)?;
                if let (Some((_, T::Pipe, None)), Some(PatElem::Var { frag: frag @ Fragment::Pat, .. })) = (&sep, inner.last_mut()) {
                    *frag = Fragment::PatParam;
                }
                out.push(PatElem::Rep { inner, sep, op });
                i = after + 1;
                continue;
            }
            if (matches!(next.kind, T::Ident | T::RawIdent) || next.kind.is_keyword()) && sig.get(i + 2).map(|t| t.kind) == Some(T::Colon) {
                let vname = norm_ident(next.text(src)).to_string();
                out.push(PatElem::Var { name: vname, frag: Fragment::named(sig.get(i + 3)?.text(src))? });
                i += 4;
                continue;
            }
        }
        if matching_close(sig[i].kind).is_some() {
            let open = sig[i].kind;
            let (inner, after) = take_delimited(sig, i)?;
            out.push(PatElem::Group { open, inner: parse_pat(src, inner)? });
            i = after;
        } else {
            // In a macro of an edition before 2021, whose `pat` takes no alternatives.
            if let (T::Pipe, Some(PatElem::Var { frag: frag @ Fragment::Pat, .. })) = (sig[i].kind, out.last_mut()) {
                *frag = Fragment::PatParam;
            }
            out.push(PatElem::Lit(sig[i].text(src).to_string(), sig[i].kind));
            i += 1;
        }
    }
    Some(out)
}

fn parse_tpl(src: &str, sig: &[Token]) -> Option<Vec<TplElem>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < sig.len() {
        if sig[i].kind == T::Dollar {
            if let Some(next) = sig.get(i + 1) {
                if next.kind == T::Crate {
                    out.push(TplElem::CrateKw);
                    i += 2;
                    continue;
                }
                if next.kind == T::LParen {
                    let (rep_inner, mut after) = take_delimited(sig, i + 1)?;
                    let mut sep = None;
                    if after < sig.len() && !matches!(sig[after].kind, T::Star | T::Plus | T::Question) {
                        let mut stxt = sig[after].text(src).to_string();
                        let joint1 = sig[after].is_joint();
                        after += 1;
                        if joint1 && after < sig.len() && !matches!(sig[after].kind, T::Star | T::Plus | T::Question) {
                            stxt.push_str(sig[after].text(src));
                            after += 1;
                        }
                        sep = Some(stxt);
                    }
                    let op = match sig.get(after)?.kind {
                        T::Star => RepOp::ZeroOrMore,
                        T::Plus => RepOp::OneOrMore,
                        T::Question => RepOp::ZeroOrOne,
                        _ => return None,
                    };
                    out.push(TplElem::Rep { inner: parse_tpl(src, rep_inner)?, sep, op });
                    i = after + 1;
                    continue;
                }
                if matches!(next.kind, T::Ident | T::RawIdent) || next.kind.is_keyword() {
                    out.push(TplElem::Var(norm_ident(next.text(src)).to_string()));
                    i += 2;
                    continue;
                }
            }
        }
        if matching_close(sig[i].kind).is_some() {
            let (open_ch, close_ch) = match sig[i].kind {
                T::LParen => ('(', ')'),
                T::LBracket => ('[', ']'),
                _ => ('{', '}'),
            };
            let (inner, after) = take_delimited(sig, i)?;
            out.push(TplElem::Group { open: open_ch, close: close_ch, inner: parse_tpl(src, inner)? });
            i = after;
        } else {
            let txt = sig[i].text(src);
            let joint = sig[i].is_joint() && i + 1 < sig.len() && !matches!(sig[i + 1].kind, T::Dollar);
            let mut s = String::with_capacity(txt.len() + 1);
            s.push_str(txt);
            if !joint {
                s.push(' ');
            }
            out.push(TplElem::Raw(s));
            i += 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::MacroRulesDef;

    #[test]
    fn a_type_ends_where_the_block_after_it_opens() {
        let def = MacroRulesDef::parse_body("{ (fn $name:ident() -> $ret:ty $body:block) => { pub fn $name() -> $ret $body }; }").unwrap();
        let out = def.expand("fn answer() -> Option<u8> { Some(42) }", "crate").unwrap();
        assert_eq!(out.split_whitespace().collect::<String>(), "pubfnanswer()->Option<u8>{Some(42)}");
    }
}
