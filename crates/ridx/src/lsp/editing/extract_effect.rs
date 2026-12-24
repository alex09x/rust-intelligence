/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What computing an expression does besides giving its value: whether the expression of "Extract variable" can be computed before
//! what stands in front of it.

use super::extract_place::{Site, Use};
use crate::live::{Method, Takes};
use ridx_syntax::{sema_fn::norm_ident, NodeId, SyntaxKind as K, TokenKind as T};

/// What computing an expression does besides giving its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Effect {
    None,
    /// Methods that take `&self` or `self` are called, and only read as far as can be told.
    Reads,
    /// Something else may see a difference: a function, a `&mut`, an assignment, a jump.
    Any,
}

impl Site<'_> {
    /// Whether `expr` can be computed before `earlier` and nothing sees a difference. A method that takes `&self` is taken to read.
    pub fn can_overtake(&self, expr: NodeId, earlier: NodeId) -> bool {
        let (own, theirs) = (self.effect(expr), self.effect(earlier));
        // The value of what follows a `?` is only computed behind it.
        let is_ordered = (own, theirs) == (Effect::Any, Effect::Any) || (own > Effect::None && self.has_jump(earlier));
        !is_ordered && !self.changes(earlier, expr) && !self.changes(expr, earlier)
    }

    /// The method that `call` calls.
    pub fn method(&self, call: NodeId) -> Option<Method> {
        (self.types.method)(self.tree.range(self.tree.child(call, K::Name)?).start)
    }

    fn effect(&self, node: NodeId) -> Effect {
        let tree = self.tree;
        let own = match tree.kind(node) {
            K::ClosureExpr => return Effect::None,
            K::MethodCallExpr if self.is_reading(node) => Effect::Reads,
            K::MacroCall if self.is_plain_macro(node) => Effect::Reads,
            K::CallExpr if self.is_constructor(node) => Effect::None,
            K::CallExpr if self.is_making_its_type(node) => Effect::Reads,
            K::MethodCallExpr | K::CallExpr | K::MacroCall => Effect::Any,
            K::TryExpr | K::AwaitExpr | K::ReturnExpr | K::BreakExpr | K::ContinueExpr | K::YieldExpr | K::BecomeExpr => Effect::Any,
            K::BinExpr if self.is_assignment(node) => Effect::Any,
            _ => Effect::None,
        };
        tree.children(node).map(|c| self.effect(c)).max().unwrap_or(Effect::None).max(own)
    }

    /// Whether the method called in `call` only reads as far as can be told: it takes no `&mut`, gives a value, and is not of a type
    /// that is changed through a `&`.
    fn is_reading(&self, call: NodeId) -> bool {
        const CHANGED_THROUGH_REFERENCES: &[&str] = &["Cell<", "Mutex<", "RwLock<", "Atomic", "Once", "Sender<", "Receiver<", "File", "Std"];
        let is_changed = |ty: &str| CHANGED_THROUGH_REFERENCES.iter().any(|name| ty.contains(name));
        let receiver = self.tree.children(call).next().and_then(|receiver| (self.types.of)(self.tree.range(receiver)));
        self.method(call).is_some_and(|method| method.takes != Takes::Mut && !method.returns_nothing) && !receiver.is_some_and(|ty| is_changed(&ty.display))
    }

    /// Whether `call` is of a macro that makes a value of its arguments, and these call nothing.
    fn is_plain_macro(&self, call: NodeId) -> bool {
        let tree = self.tree;
        let is_known = tree.child(call, K::Path).is_some_and(|path| matches!(tree.text(path), "vec" | "format" | "stringify" | "concat" | "line" | "file"));
        is_known && tree.child(call, K::TokenTree).is_some_and(|args| tree.text(args)[1..].find(['(', '?', '!']).is_none())
    }

    /// Whether the end of `node` may not be reached.
    fn has_jump(&self, node: NodeId) -> bool {
        let tree = self.tree;
        match tree.kind(node) {
            K::ClosureExpr => false,
            K::TryExpr | K::AwaitExpr | K::ReturnExpr | K::BreakExpr | K::ContinueExpr | K::YieldExpr | K::BecomeExpr => true,
            _ => tree.children(node).any(|c| self.has_jump(c)),
        }
    }

    /// Whether `node` may change a variable that `other` names, takes a `&mut` of it or hands it over.
    pub fn changes(&self, node: NodeId, other: NodeId) -> bool {
        let tree = self.tree;
        let is_change = |n: NodeId| {
            let changed = match tree.kind(n) {
                K::RefExpr if tree.own_tokens(n).any(|(_, t)| t.kind == T::Mut) => n,
                K::BinExpr if self.is_assignment(n) => tree.children(n).next().unwrap_or(n),
                K::MethodCallExpr => match (tree.children(n).next(), self.method(n).map(|method| method.takes)) {
                    (Some(_), Some(Takes::Shared)) if self.is_reading(n) => return false,
                    (None, _) => return false,
                    (Some(receiver), Some(Takes::Value)) if !self.is_place(receiver) || self.is_copy(receiver) => return false,
                    (Some(receiver), _) => receiver,
                },
                K::MacroCall if !self.is_plain_macro(n) => n,
                K::PathExpr | K::FieldExpr if self.use_of(n) == Some(Use::Value) && !self.is_copy(n) => n,
                _ => return false,
            };
            self.share_a_variable(changed, other)
        };
        std::iter::once(node).chain(tree.descendants(node)).any(is_change)
    }

    /// Whether `call` makes a tuple struct or a variant, by the case of its name.
    pub fn is_constructor(&self, call: NodeId) -> bool {
        self.names_of_callee(call).last().is_some_and(|name| name.starts_with(|c: char| c.is_uppercase()))
    }

    /// Whether `call` is like `Vec::new()`, of a function that a type has and that gives a value of it.
    fn is_making_its_type(&self, call: NodeId) -> bool {
        let [.., owner, _] = self.names_of_callee(call)[..] else { return false };
        let made = (self.types.of)(self.tree.range(call)).map(|ty| ty.display);
        made.is_some_and(|made| made.strip_prefix(owner).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')))
    }

    fn names_of_callee(&self, call: NodeId) -> Vec<&str> {
        let tree = self.tree;
        let path = tree.children(call).next().filter(|&callee| tree.kind(callee) == K::PathExpr).and_then(|callee| tree.child(callee, K::Path));
        let names = path.into_iter().flat_map(|path| tree.children(path)).filter_map(|segment| tree.own_tokens(segment).next());
        names.map(|(_, t)| norm_ident(t.text(tree.src))).collect()
    }

    /// Whether both name a variable, or the same part of one.
    pub fn share_a_variable(&self, one: NodeId, other: NodeId) -> bool {
        let others = self.variables(other);
        self.variables(one).iter().any(|a| others.iter().any(|b| a.iter().zip(b).all(|(a, b)| a == b)))
    }

    /// The variables named in `node`, each with the fields behind it.
    fn variables(&self, node: NodeId) -> Vec<Vec<&str>> {
        let tree = self.tree;
        let mut found = Vec::new();
        for n in std::iter::once(node).chain(tree.descendants(node)) {
            match tree.kind(n) {
                K::TokenTree => found.extend(tree.tokens_of(n).iter().filter(|t| matches!(t.kind, T::Ident | T::RawIdent | T::SelfKw)).map(|t| vec![norm_ident(t.text(tree.src))])),
                K::PathExpr if !tree.text(n).contains("::") => {
                    let (mut path, mut at) = (vec![norm_ident(tree.text(n))], n);
                    while let Some(field) = Some(at).filter(|&at| at != node).and_then(|at| tree.parent(at)).filter(|&p| tree.kind(p) == K::FieldExpr) {
                        path.push(norm_ident(tree.text(field)[tree.text(at).len()..].trim_start_matches(['.', ' ', '\n'])));
                        at = field;
                    }
                    // Up to the edition of 2018 a closure captures all of a variable.
                    if std::iter::once(n).chain(tree.ancestors(n)).take_while(|&a| a >= node).any(|a| tree.kind(a) == K::ClosureExpr) {
                        path.truncate(1);
                    }
                    found.push(path);
                }
                _ => {}
            }
        }
        found
    }

    /// What of the statement or body `whole` is computed before `expr`, and what behind it, without the blocks and arms there.
    pub fn beside(&self, expr: NodeId, whole: NodeId) -> (Vec<NodeId>, Vec<NodeId>) {
        let tree = self.tree;
        let (mut before, mut behind) = (Vec::new(), Vec::new());
        for at in std::iter::once(expr).chain(tree.ancestors(expr)).take_while(|&n| n != whole) {
            for part in tree.parent(at).into_iter().flat_map(|p| tree.children(p)) {
                if part < at {
                    before.push(part);
                } else if part > at && !matches!(tree.kind(part), K::BlockExpr | K::MatchArmList | K::LetElse) {
                    behind.push(part);
                }
            }
        }
        (before, behind)
    }
}
