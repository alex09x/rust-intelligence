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
use super::generic::{self, Receiver};
use ridx_syntax::{sema_fn::norm_ident, NodeId, SyntaxKind as K, SyntaxTree, TokenKind};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Struct,
    Method,
    Field,
}

pub(super) struct Decl {
    pub output: Option<String>,
    pub name: String,
    pub owner: String,
    pub span: Range<usize>,
    pub via_trait: Option<String>,
    pub public: bool,
    pub kind: Kind,
    pub detail: String,
}

pub(super) struct Access {
    pub steps: Vec<(Kind, String)>,
    pub ty: String,
    pub arguments: std::sync::Arc<[String]>,
    pub range: Range<usize>,
    pub kind: Kind,
}

#[derive(Default)]
pub(super) struct Surface {
    pub exports: BTreeMap<String, String>,
    pub overlaid: bool,
    pub parameters: BTreeMap<String, Vec<String>>,
    pub declarations: Vec<Decl>,
    pub accesses: Vec<Access>,
}

/// Whether `text` is one name, written without `r#`.
pub(super) fn plain(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphabetic() || c == '_') && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

pub(super) fn conditional(t: &SyntaxTree<'_>, node: NodeId) -> bool {
    t.children(node).any(|n| t.kind(n) == K::Attr && t.text(n).contains("cfg"))
}

/// The names of the modules the file declares, inline ones too.
pub(super) fn module_names(t: &SyntaxTree<'_>) -> BTreeSet<String> {
    t.children(t.root()).filter(|&n| t.kind(n) == K::Module).filter_map(|n| t.child(n, K::Name)).map(|n| norm_ident(t.text(n)).to_owned()).collect()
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
                if j + 2 >= i || !plain(norm_ident(at(j))) || at(j + 1) != ":" {
                    continue;
                }
                let name = norm_ident(at(j)).to_owned();
                let detail = text[tokens[j].start as usize..tokens[i - 1].end as usize].to_owned();
                out.push(Decl {
                    output: detail.split_once(':').map(|(_, ty)| norm_ident(ty.trim().trim_start_matches('&').trim())).filter(|ty| plain(ty)).map(str::to_owned),
                    name,
                    owner: owner.into(),
                    public,
                    span: start + tokens[j].start as usize..start + tokens[j].end as usize,
                    via_trait: None,
                    kind: Kind::Field,
                    detail,
                });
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
                    let name = norm_ident(t.text(n));
                    if let Some(params) = generic::parameters(t, node).filter(|v| !v.is_empty()) {
                        result.parameters.insert(name.into(), params);
                    }
                    result.declarations.push(Decl {
                        output: None,
                        name: name.into(),
                        owner: name.into(),
                        kind: Kind::Struct,
                        span: t.range(n),
                        via_trait: None,
                        public: public(t, node),
                        detail: format!("struct {}", t.text(n)),
                    });
                    if let Some(body) = t.child(node, K::TokenTree) {
                        fields(&mut result.declarations, name, t.range(body).start, t.text(body));
                    }
                }
                K::Use if uses => {
                    for tok in t.tokens_of(node).iter().filter(|s| matches!(s.kind, TokenKind::Ident | TokenKind::RawIdent)) {
                        result.accesses.push(Access {
                            ty: norm_ident(tok.text(t.src)).into(),
                            arguments: Default::default(),
                            range: tok.start as usize..tok.end as usize,
                            kind: Kind::Struct,
                            steps: vec![],
                        });
                    }
                }
                K::Fn if uses => result.function(t, node, None),
                K::Impl => {
                    let Some((owner, via_trait)) = generic::impl_owner(t, node) else { continue };
                    let Some(list) = t.child(node, K::ItemList) else { continue };
                    let implemented: BTreeSet<_> = t.children(list).filter_map(|n| t.child(n, K::Name)).map(|n| norm_ident(t.text(n))).collect();
                    let defaults =
                        via_trait.and_then(|name| generic::local_trait(t, name)).and_then(|tr| t.child(tr, K::ItemList)).into_iter().flat_map(|body| t.children(body)).filter(
                            |&n| {
                                let is_implemented = |id| implemented.contains(norm_ident(t.text(id)));
                                t.child(n, K::BlockExpr).is_some() && t.child(n, K::WhereClause).is_none() && t.child(n, K::Name).is_some_and(|id| !is_implemented(id))
                            },
                        );
                    for f in t.children(list).chain(defaults).filter(|&n| t.kind(n) == K::Fn && !conditional(t, n)) {
                        if uses && t.parent(f) == Some(list) {
                            result.function(t, f, Some(owner));
                        }
                        if !t.child(f, K::ParamList).is_some_and(|p| t.child(p, K::SelfParam).is_some()) {
                            continue;
                        }
                        let Some(n) = t.child(f, K::Name) else { continue };
                        let detail = t.text(f).split('{').next().unwrap_or_default().trim().to_owned();
                        result.declarations.push(Decl {
                            output: t
                                .child(f, K::RetType)
                                .and_then(|ret| t.children(ret).find(|&n| t.kind(n).is_type()))
                                .and_then(|ty| Receiver::read(t, ty))
                                .map(|r| r.name.into_owned()),
                            name: norm_ident(t.text(n)).into(),
                            owner: owner.into(),
                            span: t.range(n),
                            via_trait: via_trait.map(str::to_owned),
                            kind: Kind::Method,
                            public: via_trait.is_some() || public(t, f),
                            detail,
                        });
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
        let generics: BTreeSet<_> =
            t.child(f, K::GenericParamList).into_iter().flat_map(|g| t.children(g)).filter_map(|g| t.child(g, K::Name)).map(|n| norm_ident(t.text(n))).collect();
        let mut bindings = BTreeMap::new();
        if let Some(ty) = owner.filter(|_| t.child(params, K::SelfParam).is_some()) {
            bindings.insert("self", Receiver::simple(ty));
        }
        for param in t.children(params).filter(|&p| t.kind(p) == K::Param && !conditional(t, p)) {
            let Some(pat) = t.child(param, K::IdentPat) else { continue };
            let Some(name) = t.child(pat, K::Name) else { continue };
            let Some(ty) = t.children(param).find(|&n| t.kind(n).is_type()) else { continue };
            let Some(receiver) = Receiver::read(t, ty) else { continue };
            if generics.contains(&*receiver.name) {
                continue;
            }
            self.accesses.push(receiver.access(receiver.range.clone(), Kind::Struct));
            bindings.insert(norm_ident(t.text(name)), receiver);
        }
        // Postpone each binding until its initializer is complete, including
        // "let v = v". Restore shadows when leaving their lexical scope.
        let mut pending = Vec::new();
        let mut undo = Vec::new();
        for node in t.descendants(body) {
            let start = t.range(node).start;
            while undo.last().is_some_and(|&(end, _, _)| end <= start) {
                let (_, name, previous) = undo.pop().unwrap();
                bindings.remove(name);
                if let Some(ty) = previous {
                    bindings.insert(name, ty);
                }
            }
            while pending.last().is_some_and(|&(end, _, _, _)| end <= start) {
                let (_, scope, name, ty) = pending.pop().unwrap();
                if start < scope {
                    let previous = bindings.remove(name);
                    undo.push((scope, name, previous));
                    if let Some(ty) = ty {
                        bindings.insert(name, ty);
                    }
                }
            }
            match t.kind(node) {
                K::LetStmt if !conditional(t, node) => {
                    let Some(pat) = t.child(node, K::IdentPat) else { continue };
                    let Some(name) = t.child(pat, K::Name) else { continue };
                    let Some(block) = t.parent(node).filter(|&p| t.kind(p) == K::BlockExpr) else { continue };
                    let explicit = t.children(node).find(|&n| t.kind(n).is_type());
                    let literal = t.child(node, K::RecordExpr).and_then(|expr| t.child(expr, K::Path));
                    let inferred = if let Some(ty) = explicit.or(literal) {
                        let receiver = Receiver::read(t, ty).filter(|r| !generics.contains(&*r.name));
                        if let Some(r) = &receiver {
                            self.accesses.push(r.access(r.range.clone(), Kind::Struct));
                        }
                        receiver
                    } else {
                        t.children(node).find(|&n| t.kind(n).is_expr()).and_then(|v| Receiver::expression(t, v, &bindings))
                    };
                    pending.push((t.range(node).end, t.range(block).end, norm_ident(t.text(name)), inferred));
                }
                K::IdentPat => {
                    if t.parent(node).is_some_and(|p| t.kind(p) == K::LetStmt && !conditional(t, p)) {
                        continue;
                    }
                    if let Some(name) = t.child(node, K::Name) {
                        let name = norm_ident(t.text(name));
                        if let Some(previous) = bindings.remove(name) {
                            let scope = t.ancestors(node).find(|&p| matches!(t.kind(p), K::BlockExpr | K::ClosureExpr)).unwrap_or(body);
                            undo.push((t.range(scope).end, name, Some(previous)));
                        }
                    }
                }
                K::MethodCallExpr | K::FieldExpr => {
                    let Some(receiver) = t.children(node).next() else { continue };
                    let Some(ty) = Receiver::expression(t, receiver, &bindings) else { continue };
                    if t.ancestors(node).take_while(|&n| n != body).any(|n| matches!(t.kind(n), K::Fn | K::Module | K::Impl | K::TokenTree) || conditional(t, n)) {
                        continue;
                    }
                    let range = if let Some(n) = t.child(node, K::Name) {
                        t.range(n)
                    } else {
                        let end = t.range(node).end;
                        end..end
                    };
                    self.accesses.push(ty.access(range, if t.kind(node) == K::FieldExpr { Kind::Field } else { Kind::Method }));
                }
                _ => {}
            }
        }
    }
}
