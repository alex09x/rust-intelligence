/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether the expression of "Extract variable" has another type by itself than where it stands. A `let` in front of the statement
//! expects nothing of the value, and the coercions inside it are gone.

use super::extract_place::Site;
use ridx_syntax::{NodeId, SyntaxKind as K, TokenKind as T};

/// How the types start that a value of another type is turned into where one is expected.
const POINTERS: &[&str] = &["&", "Box<", "Rc<", "Arc<", "fn(", "impl Fn"];

fn is_pointer(ty: &str) -> bool {
    POINTERS.iter().any(|kind| ty.starts_with(kind))
}

impl Site<'_> {
    /// Whether the type of `expr` was made of what is expected where it stands: `Some(&names)` is an `Option<&[u8]>` as an argument,
    /// and an `Option<&Vec<u8>>` by itself.
    pub fn is_shaped_by_its_place(&self, expr: NodeId, shown: Option<&str>) -> bool {
        let tree = self.tree;
        let is_made_of_parts = match tree.kind(expr) {
            K::TupleExpr | K::ArrayExpr | K::RecordExpr | K::ParenExpr => true,
            K::CallExpr => return self.is_call_shaped_by_its_place(expr),
            K::MacroCall => return shown.is_none_or(|shown| shown.contains("dyn ")),
            K::IfExpr | K::MatchExpr => return shown.is_none_or(|shown| shown.contains(['&', '\'']) || shown.contains("dyn ")),
            _ => false,
        };
        if !is_made_of_parts {
            return false;
        }
        let parts = tree.children(expr).flat_map(|c| if tree.kind(c).is_expr() { vec![c] } else { self.values_in(c) });
        let parts: Vec<(NodeId, Option<String>)> = parts.map(|part| (part, self.own_type(part))).collect();
        // A pointer of another kind stands in the type of the whole where that of a part would.
        let rest = parts.iter().filter_map(|(_, ty)| ty.as_deref()).fold(shown.map(str::to_string), |rest, ty| rest.map(|rest| rest.replace(ty, "")));
        let has_other_pointer = rest.is_none_or(|rest| POINTERS.iter().chain(&["dyn "]).any(|kind| rest.contains(kind)));
        // A `&mut` is lent again where one is expected, of what it points to.
        let is_lent_on = |ty: &str| ty.starts_with("&mut ") && shown.is_none_or(|shown| shown.contains(ty));
        parts.iter().any(|(part, ty)| match ty {
            Some(ty) => (has_other_pointer && is_pointer(ty)) || is_lent_on(ty) || self.is_shaped_by_its_place(*part, Some(ty)),
            None => tree.kind(*part) != K::Literal,
        })
    }

    /// The type of `node` by itself: `&two` where a `&[u8]` is expected is known as one.
    fn own_type(&self, node: NodeId) -> Option<String> {
        let tree = self.tree;
        let inner = || tree.children(node).find(|&c| tree.kind(c).is_expr());
        match tree.kind(node) {
            K::ParenExpr => self.own_type(inner()?),
            K::RefExpr => {
                let is_mut = tree.own_tokens(node).any(|(_, t)| t.kind == T::Mut);
                Some(format!("{}{}", if is_mut { "&mut " } else { "&" }, self.own_type(inner()?)?))
            }
            _ => (self.types.of)(tree.range(node)).map(|ty| ty.display),
        }
    }

    /// `mem::replace(&mut boxed, new)` where a `T` is expected takes a `&mut T`, and by itself a `&mut Box<T>`.
    fn is_call_shaped_by_its_place(&self, call: NodeId) -> bool {
        let tree = self.tree;
        let taken = tree.children(call).next().and_then(|callee| (self.types.parameters)(tree.range(callee)));
        if taken.as_ref().is_some_and(|taken| taken.is_empty()) {
            return false;
        }
        let args = tree.child(call, K::ArgList).into_iter().flat_map(|args| tree.children(args)).filter(|&c| tree.kind(c).is_expr());
        args.enumerate().any(|(i, arg)| {
            let ty = self.own_type(arg);
            let is_other = match (&ty, &taken) {
                _ if tree.kind(arg) == K::Literal => false,
                (Some(ty), Some(taken)) => is_pointer(ty) && taken.get(i).is_some_and(|taken| taken.as_ref().is_some_and(|taken| taken != ty)),
                (Some(ty), None) => is_pointer(ty),
                (None, _) => self.is_constructor(call) || matches!(tree.kind(arg), K::RefExpr | K::PathExpr | K::ClosureExpr),
            };
            is_other || self.is_shaped_by_its_place(arg, ty.as_deref())
        })
    }

    /// The values in a list of fields.
    fn values_in(&self, list: NodeId) -> Vec<NodeId> {
        let tree = self.tree;
        if !matches!(tree.kind(list), K::RecordExprFieldList | K::RecordExprField) {
            return Vec::new();
        }
        tree.children(list).flat_map(|c| if tree.kind(c).is_expr() { vec![c] } else { self.values_in(c) }).collect()
    }
}
