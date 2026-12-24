/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Bounded matcher and transcriber for [`super::mbe_parse::MacroRulesDef`].

use super::mbe_parse::{take_delimited, MacroRulesDef, PatElem, RepOp, Separator, TplElem};
use crate::lexer::lex;
use crate::parser::fragment::{Brackets, Call, Fragment};
use crate::token::Token;

pub const MAX_MBE_DEPTH: u32 = 12;
const MAX_EXPANDED_BYTES: usize = 131_072;

/// Rigid byte-offset mapping from an expanded `$var` span `[exp_start..exp_end)` back to `[orig_start..)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExpandedSpanMap {
    pub exp_start: u32,
    pub exp_end: u32,
    pub orig_start: u32,
}

#[inline]
pub fn map_span_range(spans: &[ExpandedSpanMap], exp_s: u32, exp_e: u32) -> Option<(u32, u32)> {
    let m = (exp_e >= exp_s).then(|| spans.iter().find(|m| exp_s >= m.exp_start && exp_e <= m.exp_end))??;
    let orig_s = m.orig_start + (exp_s - m.exp_start);
    Some((orig_s, orig_s + (exp_e - exp_s)))
}

/// What a fragment takes of a call: its text, where that starts, and what keeps it one piece.
#[derive(Clone, Copy, Debug)]
struct Taken<'s> {
    text: &'s str,
    start: u32,
    brackets: Brackets,
}

#[derive(Clone, Debug)]
enum BoundVal<'s> {
    Single(Taken<'s>),
    Seq(Vec<BoundVal<'s>>),
}

type Bindings<'s> = Vec<(String, BoundVal<'s>)>;

impl MacroRulesDef {
    /// Attempts to expand `call_inner_src` (the inner text of `foo! { ... }` / `foo!(...)`).
    pub fn expand(&self, call_inner_src: &str, crate_prefix: &str) -> Option<String> {
        self.expand_with_spans(call_inner_src, 0, crate_prefix, &mut Vec::new())
    }

    /// Expands `call_inner_src` (starting at byte `call_base_off` in the enclosing file) and records
    /// rigid byte-offset mappings for every transcribed metavariable fragment in `spans_out`.
    pub fn expand_with_spans(&self, call_inner_src: &str, call_base_off: u32, crate_prefix: &str, spans_out: &mut Vec<ExpandedSpanMap>) -> Option<String> {
        let matched = self.arms_taking(call_inner_src, call_base_off, |_, tpl, binds| {
            let mut out = String::new();
            spans_out.clear();
            (transcribe_seq(tpl, binds, crate_prefix, &mut out, spans_out) && out.len() <= MAX_EXPANDED_BYTES).then_some(out)
        });
        if matched.is_none() {
            spans_out.clear();
        }
        matched
    }

    /// What `take` makes of the first arm that takes the call `src` and that it makes something of.
    fn arms_taking<'s, R>(&self, src: &'s str, base_off: u32, mut take: impl FnMut(&[PatElem], &[TplElem], &Bindings<'s>) -> Option<R>) -> Option<R> {
        let sig: Vec<Token> = lex(src).into_iter().filter(|t| !t.is_trivia()).collect();
        let matcher = Matcher { src, base_off, call: Call::new(src, &sig) };
        self.arms.iter().find_map(|(pat, tpl)| {
            let mut binds = Bindings::new();
            (matcher.seq(&sig, 0, pat, &mut binds) == Some(sig.len())).then(|| take(pat, tpl, &binds))?
        })
    }

    /// The text each metavariable of the arm [`Self::expand`] uses binds in `call_inner_src`, with whether its fragment
    /// keeps it whole when transcribed (an `expr`, `ty`, `path` or `literal`; a `tt` or an `ident` is pasted as tokens).
    /// The matcher's own delimiters are not in the text: `(($x:expr))` of `((1 + 2))` binds `1 + 2`.
    pub fn bound_fragments<'s>(&self, call_inner_src: &'s str) -> Option<Vec<(bool, &'s str)>> {
        fn flatten<'s>(v: &BoundVal<'s>, grouped: bool, out: &mut Vec<(bool, &'s str)>) {
            match v {
                BoundVal::Single(taken) => out.push((grouped, taken.text)),
                BoundVal::Seq(items) => items.iter().for_each(|i| flatten(i, grouped, out)),
            }
        }
        self.arms_taking(call_inner_src, 0, |pat, tpl, binds| {
            let mut out = String::new();
            if !transcribe_seq(tpl, binds, "", &mut out, &mut Vec::new()) || out.len() > MAX_EXPANDED_BYTES {
                return None;
            }
            let mut frags = Vec::new();
            collect_pat_vars(pat, &mut frags);
            let mut bound = Vec::new();
            for (name, val) in binds {
                let grouped = frags.iter().find(|(n, _)| n == name).is_some_and(|(_, f)| !matches!(f, Fragment::Tt | Fragment::Ident | Fragment::Lifetime));
                flatten(val, grouped, &mut bound);
            }
            Some(bound)
        })
    }
}

fn collect_pat_vars(pats: &[PatElem], out: &mut Vec<(String, Fragment)>) {
    for p in pats {
        match p {
            PatElem::Var { name, frag } => out.push((name.clone(), *frag)),
            PatElem::Group { inner, .. } | PatElem::Rep { inner, .. } => collect_pat_vars(inner, out),
            PatElem::Lit(..) => {}
        }
    }
}

/// Takes a call apart as the pattern of an arm says.
struct Matcher<'s> {
    src: &'s str,
    base_off: u32,
    call: Call<'s>,
}

impl<'s> Matcher<'s> {
    /// Where `pats` end that start at the token `pos` of `sig`, all of the call or one of its groups.
    fn seq(&self, sig: &[Token], mut pos: usize, pats: &[PatElem], binds: &mut Bindings<'s>) -> Option<usize> {
        for pat in pats {
            match pat {
                PatElem::Lit(txt, kind) => {
                    let tok = sig.get(pos)?;
                    if tok.kind != *kind || tok.text(self.src) != txt {
                        return None;
                    }
                    pos += 1;
                }
                PatElem::Group { open, inner } => {
                    if sig.get(pos)?.kind != *open {
                        return None;
                    }
                    let (grp_inner, after) = take_delimited(sig, pos)?;
                    if self.seq(grp_inner, 0, inner, binds) != Some(grp_inner.len()) {
                        return None;
                    }
                    pos = after;
                }
                PatElem::Var { name, frag } => {
                    let (end, brackets) = self.call.fragment(sig, pos, *frag)?;
                    let taken = if pos == end {
                        Taken { text: "", start: self.base_off, brackets }
                    } else {
                        let start = sig[pos].start;
                        Taken { text: &self.src[start as usize..sig[end - 1].end as usize], start: self.base_off.wrapping_add(start), brackets }
                    };
                    binds.push((name.clone(), BoundVal::Single(taken)));
                    pos = end;
                }
                PatElem::Rep { inner, sep, op } => pos = self.rep(sig, pos, (inner, sep.as_ref(), *op), binds)?,
            }
        }
        Some(pos)
    }

    /// Where a repetition ends: an inner sequence that does not go on is what follows it.
    fn rep(&self, sig: &[Token], mut pos: usize, (inner, sep, op): (&[PatElem], Option<&Separator>, RepOp), binds: &mut Bindings<'s>) -> Option<usize> {
        let mut vars = Vec::new();
        collect_pat_vars(inner, &mut vars);
        let mut per_var: Vec<Vec<BoundVal<'s>>> = vec![Vec::new(); vars.len()];
        let mut count = 0usize;
        while op != RepOp::ZeroOrOne || count == 0 {
            let mut iter_pos = pos;
            if let Some((text, kind, second)) = sep.filter(|_| count > 0) {
                let is_sep = sig.get(iter_pos).is_some_and(|t| t.kind == *kind && t.text(self.src) == text);
                if !is_sep || second.is_some_and(|second| sig.get(iter_pos + 1).map(|t| t.kind) != Some(second)) {
                    break;
                }
                iter_pos += 1 + usize::from(second.is_some());
            }
            let mut iter_binds = Bindings::new();
            let Some(next_pos) = self.seq(sig, iter_pos, inner, &mut iter_binds).filter(|&next| next != pos) else {
                break;
            };
            for ((name, _), all) in vars.iter().zip(&mut per_var) {
                if let Some((_, val)) = iter_binds.iter().find(|(n, _)| n == name) {
                    all.push(val.clone());
                }
            }
            pos = next_pos;
            count += 1;
        }
        if op == RepOp::OneOrMore && count == 0 {
            return None;
        }
        binds.extend(vars.into_iter().zip(per_var).map(|((name, _), seq)| (name, BoundVal::Seq(seq))));
        Some(pos)
    }
}

/// Whether the template goes on with `::`.
fn is_path_ahead(rest: &[TplElem]) -> bool {
    matches!(rest, [TplElem::Raw(first), TplElem::Raw(second), ..] if first == ":" && second.starts_with(':'))
}

fn transcribe_seq(tpl: &[TplElem], binds: &Bindings<'_>, crate_prefix: &str, out: &mut String, spans: &mut Vec<ExpandedSpanMap>) -> bool {
    for (at, elem) in tpl.iter().enumerate() {
        if out.len() > MAX_EXPANDED_BYTES {
            return false;
        }
        match elem {
            TplElem::Raw(s) => out.push_str(s),
            TplElem::CrateKw => {
                // Another crate, from the root: where the macro is called, a module may have the crate's name.
                if crate_prefix != "crate" {
                    out.push_str("::");
                }
                out.push_str(crate_prefix);
                out.push(' ');
            }
            TplElem::Var(name) => {
                let taken = match binds.iter().rfind(|(n, _)| n == name) {
                    Some((_, BoundVal::Single(taken))) => taken,
                    Some(_) => return false,
                    // It belongs to a macro that this one declares.
                    None => {
                        out.push('$');
                        out.push_str(name);
                        out.push(' ');
                        continue;
                    }
                };
                let around = match taken.brackets {
                    Brackets { angle: true, .. } if is_path_ahead(&tpl[at + 1..]) => Some(('<', '>')),
                    Brackets { round: true, .. } => Some(('(', ')')),
                    _ => None,
                };
                out.extend(around.map(|(open, _)| open));
                let exp_start = out.len() as u32;
                out.push_str(taken.text);
                let exp_end = out.len() as u32;
                if exp_end > exp_start {
                    spans.push(ExpandedSpanMap { exp_start, exp_end, orig_start: taken.start });
                }
                out.extend(around.map(|(_, close)| close));
                out.push(' ');
            }
            TplElem::Group { open, close, inner } => {
                out.push(*open);
                if !transcribe_seq(inner, binds, crate_prefix, out, spans) {
                    return false;
                }
                out.push(*close);
                out.push(' ');
            }
            TplElem::Rep { inner, sep, op } => {
                let Some(len) = find_rep_len(inner, binds) else {
                    if *op == RepOp::OneOrMore {
                        return false;
                    }
                    continue;
                };
                for idx in 0..len {
                    if idx > 0 {
                        if let Some(s) = sep {
                            out.push_str(s);
                            out.push(' ');
                        }
                    }
                    let mut sliced = Bindings::with_capacity(binds.len());
                    for (k, v) in binds {
                        match v {
                            BoundVal::Single(_) => sliced.push((k.clone(), v.clone())),
                            BoundVal::Seq(items) => sliced.push((k.clone(), items.get(idx).cloned().unwrap_or_else(|| BoundVal::Seq(Vec::new())))),
                        }
                    }
                    if !transcribe_seq(inner, &sliced, crate_prefix, out, spans) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn find_rep_len(inner: &[TplElem], binds: &Bindings<'_>) -> Option<usize> {
    for e in inner {
        match e {
            TplElem::Var(name) => {
                if let Some((_, BoundVal::Seq(items))) = binds.iter().rfind(|(n, _)| n == name) {
                    return Some(items.len());
                }
            }
            TplElem::Group { inner: g, .. } | TplElem::Rep { inner: g, .. } => {
                if let Some(n) = find_rep_len(g, binds) {
                    return Some(n);
                }
            }
            _ => {}
        }
    }
    None
}
