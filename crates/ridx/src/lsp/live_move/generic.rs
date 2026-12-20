/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Explicit type applications and unconstrained impls. Bounds and specializations
//! must be proven by the trait solver before their methods can be offered.
use super::surface::{conditional, plain, Access, Decl, Kind, Surface};
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree};
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
pub(super) struct Receiver<'a> {
    pub name: &'a str,
    pub range: Range<usize>,
    arguments: Arc<[String]>,
}

impl<'a> Receiver<'a> {
    pub fn simple(name: &'a str) -> Self {
        Self { name, range: 0..0, arguments: Default::default() }
    }

    pub fn read(t: &SyntaxTree<'a>, mut ty: NodeId) -> Option<Self> {
        while t.kind(ty) == K::RefType {
            ty = t.children(ty).find(|&n| t.kind(n).is_type())?;
        }
        let path = if t.kind(ty) == K::Path { ty } else { t.child(ty, K::Path)? };
        let mut segments = t.children(path).filter(|&n| t.kind(n) == K::PathSegment);
        let seg = segments.next()?;
        if segments.next().is_some() || t.range(seg).start != t.range(ty).start {
            return None;
        }
        let mut receiver = Self::simple(t.text(seg));
        if let Some(list) = t.child(seg, K::GenericArgList) {
            receiver.name = t.src[t.range(seg).start..t.range(list).start].trim_end().trim_end_matches("::");
            let mut arguments = Vec::new();
            for arg in t.children(list) {
                if t.kind(arg) != K::TypeArg {
                    return None;
                }
                arguments.push(t.text(arg).to_owned());
            }
            receiver.arguments = arguments.into();
        }
        if !plain(receiver.name) {
            return None;
        }
        let start = t.range(seg).start;
        receiver.range = start..start + receiver.name.len();
        Some(receiver)
    }

    pub fn access(&self, range: Range<usize>, kind: Kind) -> Access {
        Access { ty: self.name.into(), arguments: self.arguments.clone(), range, kind }
    }
}

pub(super) fn parameters(t: &SyntaxTree<'_>, node: NodeId) -> Option<Vec<String>> {
    let Some(list) = t.child(node, K::GenericParamList) else { return Some(Vec::new()) };
    t.children(list)
        .map(|param| {
            let name = t.text(t.child(param, K::Name)?);
            (t.kind(param) == K::TypeParam && t.text(param).trim() == name).then(|| name.to_owned())
        })
        .collect()
}

pub(super) fn local_trait(t: &SyntaxTree<'_>, name: &str) -> Option<NodeId> {
    let mut candidates = t.children(t.root()).filter(|&n| {
        t.kind(n) == K::Trait && !conditional(t, n) && t.child(n, K::Name).is_some_and(|id| t.text(id) == name) && t.child(n, K::Visibility).is_some_and(|v| t.text(v) == "pub")
    });
    let hit = candidates.next()?;
    candidates.next().is_none().then_some(hit)
}

pub(super) fn impl_owner<'s>(t: &SyntaxTree<'s>, node: NodeId) -> Option<(&'s str, Option<&'s str>)> {
    if t.child(node, K::WhereClause).is_some() {
        return None;
    }
    let mut types = t.children(node).filter(|&n| t.kind(n).is_type());
    let first = types.next()?;
    let (ty, via) = if let Some(second) = types.next() {
        let name = t.text(first);
        if !plain(name) || local_trait(t, name).is_none() {
            return None;
        }
        (second, Some(name))
    } else {
        (first, None)
    };
    let receiver = Receiver::read(t, ty)?;
    if receiver.arguments.as_ref() != parameters(t, node)?.as_slice() {
        return None;
    }
    Some((receiver.name, via))
}

impl Surface {
    pub fn detail(&self, decl: &Decl, access: Option<&Access>) -> String {
        let detail = &decl.detail;
        if decl.kind != Kind::Field {
            return detail.clone();
        }
        let Some((args, params)) = access.map(|a| &a.arguments).zip(self.parameters.get(&decl.owner)) else { return detail.clone() };
        if args.len() != params.len() {
            return detail.clone();
        }
        let Some((field, ty)) = detail.split_once(':') else { return detail.clone() };
        let mut out = format!("{field}:");
        for tok in ridx_syntax::lex(ty) {
            let text = tok.text(ty);
            if let Some(pos) = params.iter().position(|p| p == text) {
                out.push_str(&args[pos]);
            } else {
                out.push_str(text);
            }
        }
        out
    }
}
