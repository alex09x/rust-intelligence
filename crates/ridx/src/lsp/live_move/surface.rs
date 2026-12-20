/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Names and typed receiver uses in one ordinary file module. Keep byte ranges
//! into the current text, never positions borrowed from an older index.
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Struct,
    Method,
    Field,
}

pub(super) struct Decl {
    pub name: String,
    pub owner: String,
    pub start: usize,
    pub public: bool,
    pub kind: Kind,
    pub detail: String,
}

pub(super) struct Access {
    pub ty: String,
    pub range: Range<usize>,
    pub kind: Kind,
}

#[derive(Default)]
pub(super) struct Surface {
    pub declarations: Vec<Decl>,
    pub accesses: Vec<Access>,
}

fn plain(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphabetic() || c == '_') && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn conditional(t: &SyntaxTree<'_>, node: NodeId) -> bool {
    t.children(node).any(|n| t.kind(n) == K::Attr && t.text(n).contains("cfg"))
}

fn public(t: &SyntaxTree<'_>, node: NodeId) -> bool {
    t.child(node, K::Visibility).is_some_and(|n| t.text(n) == "pub")
}

// The CST stores named struct bodies as token trees. Split only at field
// boundaries, respecting generic types, tuple types and function signatures.
fn fields(out: &mut Vec<Decl>, owner: &str, start: usize, text: &str) {
    if !text.starts_with('{') || !text.ends_with('}') {
        return;
    }
    let tokens: Vec<_> = ridx_syntax::lex(text).into_iter().filter(|t| !t.is_trivia()).collect();
    let (mut first, mut depth) = (1, 0usize);
    for i in 1..tokens.len() {
        let at = |n: usize| tokens[n].text(text);
        match at(i) {
            "(" | "[" | "{" | "<" => depth += 1,
            ")" | "]" | "}" | ">" if depth > 0 => {
                if at(i) != ">" || at(i - 1) != "-" {
                    depth -= 1;
                }
            }
            "," | "}" if depth == 0 => {
                let public = at(first) == "pub";
                let j = first + usize::from(public);
                first = i + 1;
                if j + 2 >= i || !plain(at(j)) || at(j + 1) != ":" {
                    continue;
                }
                let name = at(j).to_owned();
                let detail = text[tokens[j].start as usize..tokens[i - 1].end as usize].to_owned();
                out.push(Decl { name, owner: owner.into(), public, start: start + tokens[j].start as usize, kind: Kind::Field, detail });
            }
            _ => {}
        }
    }
}

impl Surface {
    pub fn read(t: &SyntaxTree<'_>, uses: bool) -> Self {
        let mut result = Self::default();
        for node in t.children(t.root()).filter(|&n| !conditional(t, n)) {
            match t.kind(node) {
                K::Struct => {
                    let Some(n) = t.child(node, K::Name) else { continue };
                    let name = t.text(n);
                    result.declarations.push(Decl {
                        name: name.into(),
                        owner: name.into(),
                        kind: Kind::Struct,
                        start: t.range(n).start,
                        public: public(t, node),
                        detail: format!("struct {name}"),
                    });
                    if let Some(body) = t.child(node, K::TokenTree) {
                        fields(&mut result.declarations, name, t.range(body).start, t.text(body));
                    }
                }
                K::Fn if uses => result.function(t, node, None),
                K::Impl => {
                    let mut types = t.children(node).filter(|&x| t.kind(x).is_type());
                    let Some(ty) = types.next() else { continue };
                    let owner = t.text(ty);
                    if types.next().is_some() || !plain(owner) || t.child(node, K::GenericParamList).is_some() {
                        continue;
                    }
                    let Some(list) = t.child(node, K::ItemList) else { continue };
                    for f in t.children(list).filter(|&n| t.kind(n) == K::Fn && !conditional(t, n)) {
                        if uses {
                            result.function(t, f, Some(owner));
                        }
                        if !t.child(f, K::ParamList).is_some_and(|p| t.child(p, K::SelfParam).is_some()) {
                            continue;
                        }
                        let Some(n) = t.child(f, K::Name) else { continue };
                        let detail = t.text(f).split('{').next().unwrap_or_default().trim().to_owned();
                        result.declarations.push(Decl { name: t.text(n).into(), owner: owner.into(), start: t.range(n).start, kind: Kind::Method, public: public(t, f), detail });
                    }
                }
                _ => {}
            }
        }
        result
    }

    fn function(&mut self, t: &SyntaxTree<'_>, f: NodeId, owner: Option<&str>) {
        let Some(params) = t.child(f, K::ParamList) else { return };
        let Some(body) = t.child(f, K::BlockExpr) else { return };
        let generics: BTreeSet<_> = t.child(f, K::GenericParamList).into_iter().flat_map(|g| t.children(g)).filter_map(|g| t.child(g, K::Name)).map(|n| t.text(n)).collect();
        let mut bindings = BTreeMap::new();
        if let Some(ty) = owner.filter(|_| t.child(params, K::SelfParam).is_some()) {
            bindings.insert("self", ty);
        }
        for param in t.children(params).filter(|&p| t.kind(p) == K::Param && !conditional(t, p)) {
            let Some(pat) = t.child(param, K::IdentPat) else { continue };
            let Some(name) = t.child(pat, K::Name) else { continue };
            let Some(mut ty) = t.children(param).find(|&n| t.kind(n).is_type()) else { continue };
            while t.kind(ty) == K::RefType {
                let Some(inner) = t.children(ty).find(|&n| t.kind(n).is_type()) else { break };
                ty = inner;
            }
            let spelling = t.text(ty);
            if !plain(spelling) || generics.contains(spelling) {
                continue;
            }
            self.accesses.push(Access { ty: spelling.into(), range: t.range(ty), kind: Kind::Struct });
            bindings.insert(t.text(name), spelling);
        }
        // A local is only visible after its initializer. Restrict new bindings to
        // this function's outer block. Inner bindings may shadow, never leak.
        let mut pending = None;
        for node in t.descendants(body) {
            if let Some((end, name, ty)) = pending {
                if t.range(node).start >= end {
                    bindings.insert(name, ty);
                    pending = None;
                }
            }
            match t.kind(node) {
                K::LetStmt if t.parent(node) == Some(body) && !conditional(t, node) => {
                    let Some(pat) = t.child(node, K::IdentPat) else { continue };
                    let Some(name) = t.child(pat, K::Name) else { continue };
                    let explicit = t.children(node).find(|&n| t.kind(n).is_type());
                    let literal = t.child(node, K::RecordExpr).and_then(|expr| t.child(expr, K::Path));
                    let Some(mut ty) = explicit.or(literal) else { continue };
                    while t.kind(ty) == K::RefType {
                        let Some(inner) = t.children(ty).find(|&n| t.kind(n).is_type()) else { break };
                        ty = inner;
                    }
                    let spelling = t.text(ty);
                    if !plain(spelling) || generics.contains(spelling) {
                        continue;
                    }
                    self.accesses.push(Access { ty: spelling.into(), range: t.range(ty), kind: Kind::Struct });
                    pending = Some((t.range(node).end, t.text(name), spelling));
                }
                K::IdentPat => {
                    // Conservative after a shadowing binding, including closure parameters.
                    if let Some(name) = t.child(node, K::Name) {
                        bindings.remove(t.text(name));
                    }
                }
                K::MethodCallExpr | K::FieldExpr => {
                    let Some(receiver) = t.children(node).next() else { continue };
                    let Some(&ty) = bindings.get(t.text(receiver)) else { continue };
                    if t.ancestors(node).take_while(|&n| n != body).any(|n| matches!(t.kind(n), K::Fn | K::Module | K::Impl | K::TokenTree) || conditional(t, n)) {
                        continue;
                    }
                    let range = if let Some(n) = t.child(node, K::Name) {
                        t.range(n)
                    } else {
                        let end = t.range(node).end;
                        end..end
                    };
                    self.accesses.push(Access { ty: ty.into(), range, kind: if t.kind(node) == K::FieldExpr { Kind::Field } else { Kind::Method } });
                }
                _ => {}
            }
        }
    }
}
