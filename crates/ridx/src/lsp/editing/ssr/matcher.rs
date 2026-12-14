/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether a node of a source's syntax tree has the shape of a rule's pattern: the same kinds and tokens, trivia
//! aside, each placeholder taking a whole expression (or type) and a placeholder used twice taking the same text twice.
//! A path or a method name is matched by its last name here; what it resolves to is checked after (`resolve`).

use super::rule::{placeholder_of, segments};
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, Token, TokenKind as T};

/// A name of the pattern that the match must resolve as the pattern's does: the pattern's spelling of it (a path's
/// text, or a method's name), and the byte offset in the source of the name matched with it.
#[derive(Clone, Debug)]
pub(crate) struct Name {
    pub pattern: String,
    pub method: bool,
    pub at: usize,
    /// The matched path as the source writes it (`m::name` for the pattern's `name`).
    pub written: String,
}

/// What a match binds: each placeholder's node in the source, and the names to resolve.
#[derive(Debug, Default)]
pub(crate) struct Bound {
    pub placeholders: Vec<(String, NodeId)>,
    pub names: Vec<Name>,
}

/// One element of a node: a significant token of its own, or a child node.
#[derive(Clone, Copy)]
enum El {
    Tok(Token),
    Node(NodeId),
}

fn elements(tree: &SyntaxTree, id: NodeId) -> Vec<El> {
    let n = *tree.node(id);
    let mut out = Vec::new();
    let mut kids = tree.children(id).filter(|&c| tree.node(c).end > tree.node(c).first).peekable();
    let mut i = n.first as usize;
    while i < n.end as usize {
        if let Some(&k) = kids.peek() {
            if i >= tree.node(k).first as usize {
                out.push(El::Node(k));
                i = tree.node(k).end as usize;
                kids.next();
                continue;
            }
        }
        let t = tree.tokens[i];
        if !t.is_trivia() {
            out.push(El::Tok(t));
        }
        i += 1;
    }
    out
}

/// The text of `id` with its trivia dropped, for comparing two bindings of one placeholder.
fn squeezed(tree: &SyntaxTree, id: NodeId) -> String {
    tree.tokens_of(id).iter().filter(|t| !t.is_trivia()).map(|t| t.text(tree.src)).collect::<Vec<_>>().join(" ")
}

/// Whether `node` of `src` has the shape of the pattern's `pat_node`, adding what it binds to `bound`.
pub(crate) fn matches(pat: &SyntaxTree, pat_node: NodeId, src: &SyntaxTree, node: NodeId, bound: &mut Bound) -> bool {
    if let Some(name) = placeholder_of(pat, pat_node) {
        let fits = if pat.kind(pat_node) == K::PathType { src.kind(node).is_type() } else { src.kind(node).is_expr() };
        if !fits {
            return false;
        }
        if let Some(&(_, earlier)) = bound.placeholders.iter().find(|(n, _)| n == name) {
            return squeezed(src, earlier) == squeezed(src, node);
        }
        bound.placeholders.push((name.to_string(), node));
        return true;
    }
    if pat.kind(pat_node) != src.kind(node) {
        return false;
    }
    if pat.kind(pat_node) == K::Path {
        return paths_match(pat, pat_node, src, node, bound);
    }
    let (ps, ss) = (elements(pat, pat_node), elements(src, node));
    if ps.len() != ss.len() {
        return false;
    }
    for (p, s) in ps.iter().zip(&ss) {
        let ok = match (p, s) {
            (El::Tok(a), El::Tok(b)) => a.kind == b.kind && a.text(pat.src) == b.text(src.src),
            (El::Node(a), El::Node(b)) => {
                // A method's name: the same name, which must resolve as the pattern's does.
                if pat.kind(pat_node) == K::MethodCallExpr && pat.kind(*a) == K::Name {
                    let same = pat.kind(*a) == src.kind(*b) && pat.text(*a) == src.text(*b);
                    if same {
                        bound.names.push(Name { pattern: pat.text(*a).to_string(), method: true, at: src.range(*b).start, written: src.text(*b).to_string() });
                    }
                    same
                } else {
                    matches(pat, *a, src, *b, bound)
                }
            }
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// A path of the pattern and one of the source: the same last name, and each generic argument list the pattern gives
/// matched by the source's segment in its place, counted from the last (`Foo::<$t>::new` binds `$t` from
/// `Foo::<u8>::new`; `Foo::<u8>::new` does not match `Foo::<String>::new`: review of f193e5be). The rest may be
/// spelled otherwise (`name` and `m::name`); what both resolve to decides.
fn paths_match(pat: &SyntaxTree, pat_path: NodeId, src: &SyntaxTree, path: NodeId, bound: &mut Bound) -> bool {
    let segs = |t: &SyntaxTree, p: NodeId| t.children(p).filter(|&c| t.kind(c) == K::PathSegment).collect::<Vec<_>>();
    let (psegs, ssegs) = (segs(pat, pat_path), segs(src, path));
    let (Some(&ps), Some(&ss)) = (psegs.last(), ssegs.last()) else { return false };
    let name = |t: &SyntaxTree, seg: NodeId| {
        t.own_tokens(seg).find(|(_, tok)| matches!(tok.kind, T::Ident | T::RawIdent | T::SelfType | T::SelfKw | T::Super | T::Crate)).map(|(_, tok)| tok)
    };
    let (Some(pn), Some(sn)) = (name(pat, ps), name(src, ss)) else { return false };
    if pn.text(pat.src) != sn.text(src.src) {
        return false;
    }
    for (i, &pseg) in psegs.iter().rev().enumerate() {
        let Some(pa) = pat.child(pseg, K::GenericArgList) else { continue };
        let sa = ssegs.len().checked_sub(i + 1).and_then(|j| src.child(ssegs[j], K::GenericArgList));
        match sa {
            Some(sa) if matches(pat, pa, src, sa, bound) => {}
            _ => return false,
        }
    }
    bound.names.push(Name { pattern: segments(pat, pat_path), method: false, at: sn.start as usize, written: segments(src, path) });
    true
}
