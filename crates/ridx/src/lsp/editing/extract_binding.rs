/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! How the variable of "Extract variable" holds the value: as it is, `mut`, or a reference to the place it is read from. What
//! would not compile is not offered.

use super::extract_place::{LetPlace, Site, Use};
use crate::live::Takes;
use ridx_syntax::{NodeId, SyntaxKind as K, TokenKind as T};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Binding {
    /// `let name = value;`
    Plain,
    /// `let mut name = value;`
    Mut,
    /// `let name = &value;`
    Ref,
    /// `let name = &mut value;`
    RefMut,
    /// `let name = &*value;` and `let name = &mut *value;`, of a value that is a `&mut`.
    Reborrow,
    ReborrowMut,
}

impl Site<'_> {
    /// How the variable for `expr`, with its `let` at `place`, holds the value.
    pub fn binding(&self, expr: NodeId, place: LetPlace) -> Option<Binding> {
        let tree = self.tree;
        let ty = (self.types.of)(tree.range(expr));
        let (shown, is_copy) = (ty.as_ref().map(|ty| ty.display.as_str()), ty.as_ref().is_some_and(|ty| ty.is_copy));
        if matches!(shown, Some("()" | "!")) {
            return None;
        }
        let used = if matches!(place, LetPlace::Instead(_)) { Use::Value } else { self.use_of(expr)? };
        let is_mut_ref = |shown: &str| shown.starts_with("&mut ");
        let (before, behind) = self.beside(expr, place.whole());
        // `self.items.insert(self.len(), …)` takes its `&mut` in front of the arguments, for what is behind them.
        let is_taken_before = |&n: &NodeId| self.is_place(n) && self.use_of(n) == Some(Use::Changed) && self.share_a_variable(n, expr);
        // What a method lends of a copy would not outlive it.
        let lends = || self.method_on(expr).is_some_and(|call| self.method(call).is_none_or(|method| method.is_lending));
        let binding = if self.is_place(expr) {
            match used {
                Use::Value | Use::Part | Use::Compared | Use::Matched | Use::Deref if is_copy => Binding::Plain,
                Use::Shared if is_copy && !lends() => Binding::Plain,
                // Moved out of where it is, as it was. Of a `&mut` behind a reference only what it points to is lent.
                Use::Value if shown.is_some_and(|shown| is_sized(shown) && (!is_mut_ref(shown) || self.is_owned(expr))) => Binding::Plain,
                Use::Shared if !behind.iter().any(|&n| self.changes(n, expr)) && !before.iter().any(is_taken_before) => {
                    if shown.is_some_and(is_mut_ref) {
                        Binding::Reborrow
                    } else {
                        Binding::Ref
                    }
                }
                Use::Changed if !before.iter().chain(&behind).any(|&n| self.share_a_variable(n, expr)) => {
                    if is_mut_ref(shown?) {
                        Binding::ReborrowMut
                    } else {
                        Binding::RefMut
                    }
                }
                _ => return None,
            }
        } else {
            match used {
                Use::Changed | Use::DerefMut if !is_mut_ref(shown?) => Binding::Mut,
                Use::BorrowedMut => Binding::Mut,
                Use::Shared if tree.kind(expr) == K::ArrayExpr && self.is_constant(expr) => return None,
                _ => Binding::Plain,
            }
        };
        // The compiler keeps `&[1, 2]` and `[].iter_mut()` for the whole program.
        let is_kept = |n: NodeId| tree.kind(n) == K::RefExpr && tree.children(n).all(|c| self.is_constant(c)) || tree.kind(n) == K::ArrayExpr && tree.children(n).next().is_none();
        let is_part_of_kept = tree.ancestors(expr).take_while(|&a| tree.kind(a).is_expr()).any(is_kept) || (is_kept(expr) && tree.kind(expr) == K::ArrayExpr);
        // What the outer `&` takes lives as long as the variable.
        let made = if tree.kind(expr) == K::RefExpr { tree.children(expr).next()? } else { expr };
        let is_ref = !matches!(binding, Binding::Plain | Binding::Mut);
        let is_sound = !(is_part_of_kept
            || (is_ref && self.is_part_kept_borrowed(expr))
            || self.points_to_a_temporary(made)
            || self.outlives_the_variable(expr, place, is_copy)
            || self.is_shaped_by_its_place(expr, shown));
        is_sound.then_some(binding)
    }

    /// Whether `node` names a place in memory, which a `let` would move the value out of.
    pub fn is_place(&self, node: NodeId) -> bool {
        let tree = self.tree;
        match tree.kind(node) {
            K::PathExpr | K::FieldExpr | K::IndexExpr => true,
            K::PrefixExpr => self.operator(node) == "*",
            K::ParenExpr => tree.children(node).any(|inner| self.is_place(inner)),
            _ => false,
        }
    }

    /// Whether the place `node` is part of a variable, and not behind a reference.
    fn is_owned(&self, node: NodeId) -> bool {
        let tree = self.tree;
        match tree.kind(node) {
            K::PathExpr => true,
            K::FieldExpr => tree.children(node).next().is_some_and(|base| self.is_owned(base) && (self.types.of)(tree.range(base)).is_some_and(|ty| !ty.display.starts_with('&'))),
            _ => false,
        }
    }

    /// The call of a method on `node`.
    fn method_on(&self, node: NodeId) -> Option<NodeId> {
        let tree = self.tree;
        tree.parent(node).filter(|&p| tree.kind(p) == K::MethodCallExpr && tree.children(p).next() == Some(node))
    }

    /// Whether a pattern in `node`, a `match` or a `let`, borrows what it is matched against.
    fn has_ref_pattern(&self, node: NodeId) -> bool {
        let tree = self.tree;
        let mut patterns = tree.descendants(node).filter(|&n| tree.kind(n) == K::IdentPat);
        patterns.any(|pattern| tree.own_tokens(pattern).any(|(_, t)| t.kind == T::Ref))
    }

    /// What is done with the value of `node`.
    pub fn use_of(&self, node: NodeId) -> Option<Use> {
        let tree = self.tree;
        let is_paren = |&n: &NodeId| tree.parent(n).is_some_and(|p| tree.kind(p) == K::ParenExpr);
        let outer = std::iter::successors(Some(node), |n| Some(*n).filter(is_paren).and_then(|n| tree.parent(n))).last()?;
        let parent = tree.parent(outer)?;
        let is_first = tree.children(parent).find(|&c| tree.kind(c) != K::Attr) == Some(outer);
        Some(match tree.kind(parent) {
            K::MethodCallExpr => match self.method(parent)?.takes {
                Takes::Shared => Use::Shared,
                Takes::Mut => Use::Changed,
                // By value, or by the reference that the method is declared for.
                Takes::Value if !self.is_place(node) || self.is_copy(node) || self.is_owned(node) => Use::Value,
                Takes::Value => return None,
            },
            K::FieldExpr => self.use_through(parent)?,
            K::IndexExpr if is_first => self.use_through(parent)?,
            K::PrefixExpr if self.operator(parent) == "*" => match self.use_through(parent)? {
                Use::Changed => Use::DerefMut,
                _ => Use::Deref,
            },
            K::RefExpr if tree.own_tokens(parent).any(|(_, t)| t.kind == T::Ident) => return None,
            K::RefExpr if tree.own_tokens(parent).any(|(_, t)| t.kind == T::Mut) => Use::BorrowedMut,
            K::RefExpr => Use::Borrowed,
            K::BinExpr if self.is_assignment(parent) => {
                let is_named_argument = tree.parent(parent).is_some_and(|args| tree.kind(args) == K::ArgList && self.use_by_macro(args, parent) == Some(Some(Use::Shared)));
                match is_first {
                    true => return None,
                    false if is_named_argument => Use::Shared,
                    false => Use::Value,
                }
            }
            K::BinExpr if matches!(self.operator(parent).as_str(), "==" | "!=" | "<" | ">" | "<=" | ">=") => Use::Compared,
            K::ArgList => self.use_by_macro(parent, outer).unwrap_or(Some(Use::Value))?,
            K::MatchExpr | K::LetExpr if self.is_place(node) && self.has_ref_pattern(parent) => return None,
            K::MatchExpr | K::LetExpr | K::RecordExprFieldList => Use::Matched,
            K::LetStmt => {
                let pattern = tree.children(parent).find(|&c| tree.kind(c).is_pat())?;
                let is_name = tree.kind(pattern) == K::IdentPat && tree.children(pattern).count() == 1 && !tree.own_tokens(pattern).any(|(_, t)| t.kind == T::Ref);
                match is_name {
                    true => Use::Value,
                    false if self.is_place(node) && self.has_ref_pattern(pattern) => return None,
                    false => Use::Matched,
                }
            }
            // A callee may be called through a reference.
            K::CallExpr | K::WhileExpr => return None,
            K::RecordExprField if !tree.own_tokens(parent).any(|(_, t)| t.kind == T::Colon) => return None,
            K::RecordExprField | K::ExprStmt | K::BlockExpr | K::MatchArm => Use::Value,
            kind if kind.is_expr() => Use::Value,
            _ => return None,
        })
    }

    /// What is done with a value of which `part` is a field, an element or what it points to.
    fn use_through(&self, part: NodeId) -> Option<Use> {
        let tree = self.tree;
        let is_changed = tree.parent(part).is_some_and(|p| self.is_assignment(p) && tree.children(p).next() == Some(part));
        if is_changed {
            return Some(Use::Changed);
        }
        Some(match self.use_of(part)? {
            Use::Shared | Use::Compared | Use::Borrowed | Use::Deref => Use::Shared,
            Use::Changed | Use::BorrowedMut | Use::DerefMut => Use::Changed,
            Use::Value | Use::Part | Use::Matched if self.is_copy(part) => Use::Shared,
            Use::Value | Use::Part | Use::Matched => Use::Part,
        })
    }

    pub fn is_copy(&self, node: NodeId) -> bool {
        (self.types.of)(self.tree.range(node)).is_some_and(|ty| ty.is_copy)
    }

    /// Whether a part of `expr` may stay borrowed behind the place it is used at, in a variable or in the arms of a `match`: all of
    /// it would be, by the variable for it.
    fn is_part_kept_borrowed(&self, expr: NodeId) -> bool {
        let tree = self.tree;
        let is_in_part = tree.parent(expr).is_some_and(|p| matches!(tree.kind(p), K::FieldExpr | K::IndexExpr));
        let is_kept = |&n: &NodeId| match tree.parent(n) {
            Some(p) if matches!(tree.kind(p), K::LetStmt | K::LetExpr | K::MatchExpr | K::ForExpr) || self.is_assignment(p) => {
                (self.types.of)(tree.range(n)).is_none_or(|ty| ty.may_borrow)
            }
            _ => false,
        };
        is_in_part
            && tree.ancestors(expr).take_while(|&n| tree.kind(n).is_expr() || matches!(tree.kind(n), K::ArgList | K::RecordExprFieldList | K::RecordExprField)).any(|n| is_kept(&n))
    }

    /// Whether `node` is made of literals and of what is written in capitals.
    fn is_constant(&self, node: NodeId) -> bool {
        let tree = self.tree;
        match tree.kind(node) {
            K::Literal => true,
            K::PathExpr => tree.text(node).rsplit("::").next().is_some_and(|name| name.trim().starts_with(|c: char| c.is_uppercase())),
            K::CallExpr => self.is_constructor(node) && tree.child(node, K::ArgList).is_some_and(|args| tree.children(args).all(|c| self.is_constant(c))),
            K::ParenExpr | K::TupleExpr | K::ArrayExpr | K::RefExpr | K::PrefixExpr | K::BinExpr => tree.children(node).all(|c| self.is_constant(c)),
            _ => false,
        }
    }

    /// Whether the value of `node` may point into one that is made for it and dropped at the end of its `let`, as in
    /// `name().as_str()`.
    fn points_to_a_temporary(&self, node: NodeId) -> bool {
        let tree = self.tree;
        let is_temporary = |n: NodeId| {
            let base = std::iter::successors(Some(n), |&n| matches!(tree.kind(n), K::ParenExpr | K::FieldExpr | K::IndexExpr).then(|| tree.children(n).next()).flatten()).last();
            base.is_some_and(|n| !self.is_place(n) && (self.types.of)(tree.range(n)).is_none_or(|ty| !ty.display.starts_with('&')))
        };
        let is_mut = || tree.own_tokens(node).any(|(_, t)| t.kind == T::Mut);
        let of_own = match tree.kind(node) {
            K::ClosureExpr => return false,
            K::MethodCallExpr => tree.children(node).next().is_some_and(is_temporary) && self.method(node).is_none_or(|method| method.takes != Takes::Value && method.is_lending),
            // The compiler keeps what a `&` takes of literals.
            K::RefExpr => tree.children(node).next().is_some_and(|taken| is_temporary(taken) && (is_mut() || !self.is_constant(taken))),
            _ => false,
        };
        let is_passed_on =
            || tree.children(node).any(|c| self.points_to_a_temporary(c)) && (!tree.kind(node).is_expr() || (self.types.of)(tree.range(node)).is_none_or(|ty| ty.may_borrow));
        of_own || is_passed_on()
    }

    /// Whether the end of the block or of the closure would still use the variable, which is dropped before.
    fn outlives_the_variable(&self, expr: NodeId, place: LetPlace, is_copy: bool) -> bool {
        let tree = self.tree;
        let last = match place {
            LetPlace::Before(last) if tree.kind(last).is_expr() => last,
            LetPlace::Around(body) => body,
            _ => return false,
        };
        if expr == last || is_copy || self.is_place(expr) {
            return false;
        }
        let mut is_returned = true;
        // A method lends the variable, or it is borrowed as it is.
        let is_lent = self.method_on(expr).is_none_or(|call| self.method(call).is_none_or(|method| method.is_lending));
        for n in std::iter::once(expr).chain(tree.ancestors(expr)).take_while(|&n| n != last) {
            let Some(parent) = tree.parent(n) else { return false };
            // `&name` is what the block gives, or a part of it.
            let is_part =
                matches!(tree.kind(parent), K::RefExpr | K::TupleExpr | K::ArrayExpr | K::RecordExpr | K::RecordExprFieldList | K::RecordExprField | K::ParenExpr | K::CastExpr);
            is_returned &= is_part || (tree.kind(parent) == K::ArgList && tree.parent(parent).is_some_and(|call| tree.kind(call) == K::CallExpr && self.is_constructor(call)));
            is_returned &= n != expr || tree.kind(parent) == K::RefExpr;
            // A guard of it is dropped at the end of the block, behind the variables.
            let is_guard =
                is_lent && n != expr && !self.is_place(n) && tree.kind(n).is_expr() && matches!(self.use_of(n), Some(Use::Shared | Use::Changed | Use::Deref | Use::DerefMut));
            if is_guard && (self.types.of)(tree.range(n)).is_none_or(|ty| !ty.display.starts_with('&') && ty.may_borrow) {
                return true;
            }
        }
        is_returned
    }
}

fn is_sized(ty: &str) -> bool {
    !(ty == "str" || ty.starts_with("dyn ") || (ty.starts_with('[') && !ty.contains(';')))
}
