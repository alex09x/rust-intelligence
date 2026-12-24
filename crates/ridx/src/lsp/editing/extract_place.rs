/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where the `let` of "Extract variable" goes: in front of the statement that holds the expression, in its block. The value has to be
//! computed there each time that it was and no other time, and behind the same calls.

use super::assist_locals::{named_by_file, StdOnly};
use crate::live::{ExprType, Method};
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, TokenKind as T};
use std::ops::Range;

/// What only the types tell: that of the expression at some bytes, and what the method named at a byte does.
pub(crate) struct Types<'a> {
    pub of: &'a dyn Fn(Range<usize>) -> Option<ExprType>,
    pub method: &'a dyn Fn(usize) -> Option<Method>,
    /// What the function named at some bytes takes, where that depends on the place of the call.
    pub parameters: &'a dyn Fn(Range<usize>) -> Option<Vec<Option<String>>>,
}

/// What is done with the value of an expression where it stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Use {
    /// It is moved or copied.
    Value,
    /// A part of it is moved out.
    Part,
    /// It is read through a reference that the compiler makes.
    Shared,
    /// It is changed, by a method that takes `&mut self` or by an assignment to a part of it.
    Changed,
    Compared,
    /// It is matched against a pattern.
    Matched,
    /// `*value`, read and changed.
    Deref,
    DerefMut,
    /// `&value` and `&mut value`.
    Borrowed,
    BorrowedMut,
}

/// Macros of the standard library that compute their arguments as a call does.
const MACROS: &[&str] = &[
    "format",
    "print",
    "println",
    "eprint",
    "eprintln",
    "panic",
    "todo",
    "unimplemented",
    "unreachable",
    "write",
    "writeln",
    "assert",
    "assert_eq",
    "assert_ne",
    "matches",
    "dbg",
    "vec",
];

/// How the macro `name` uses its argument `index`. None for one that it does not always compute, and for a format string.
pub(super) fn use_in_macro(name: &str, index: usize) -> Option<Use> {
    match (name, index) {
        ("dbg" | "vec", _) | ("assert", 0) => Some(Use::Value),
        ("assert_eq" | "assert_ne", 0 | 1) => Some(Use::Compared),
        ("matches", 0) => Some(Use::Matched),
        ("assert" | "assert_eq" | "assert_ne" | "matches", _) => None,
        (_, 0) | ("write" | "writeln", 1) => None,
        _ => Some(Use::Shared),
    }
}

/// A text in which the macros around the selection are written as calls of functions, every byte in its place: the tree has their
/// arguments then.
pub(super) struct Opened {
    pub text: String,
    pub macros: Vec<OpenedMacro>,
}

pub(super) struct OpenedMacro {
    name: &'static str,
    /// Where the call starts, and what the tree has of it: of `vec![…]` the brackets.
    start: usize,
    in_tree: usize,
}

impl Opened {
    /// None when a macro around the bytes `sel` of `doc` may do anything with its arguments.
    pub fn around(doc: &str, sel: &Range<usize>, std_only: StdOnly<'_>) -> Option<Self> {
        let mut opened = Self { text: doc.to_string(), macros: Vec::new() };
        loop {
            let (called, blank) = {
                let tree = ridx_syntax::parse(&opened.text);
                let inner = tree.covering(sel.start);
                let holds = |&n: &NodeId| {
                    tree.kind(n) == K::MacroCall && tree.child(n, K::TokenTree).is_some_and(|args| tree.range(args).start < sel.start && sel.end < tree.range(args).end)
                };
                let Some(call) = std::iter::once(inner).chain(tree.ancestors(inner)).filter(holds).last() else { break };
                let (path, args) = (tree.child(call, K::Path)?, tree.range(tree.child(call, K::TokenTree)?).start);
                let name = *MACROS.iter().find(|&&name| name == tree.text(path))?;
                let start = tree.range(path).start;
                if !std_only(name) || named_by_file(&tree, name, call) {
                    return None;
                }
                match (name, opened.text.as_bytes()[args]) {
                    ("vec", b'[') => (OpenedMacro { name, start, in_tree: args }, start..args),
                    ("vec", _) => return None,
                    (_, b'(') => (OpenedMacro { name, start, in_tree: start }, start + name.len()..args),
                    _ => return None,
                }
            };
            opened.macros.push(called);
            let blanks = " ".repeat(blank.len());
            opened.text.replace_range(blank, &blanks);
        }
        Some(opened)
    }
}

/// Where the `let` is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LetPlace {
    /// In front of a statement of a block, or of its last expression.
    Before(NodeId),
    /// The expression is all of this statement, which becomes the `let`.
    Instead(NodeId),
    /// In a block around the body of a match arm or a closure.
    Around(NodeId),
}

impl LetPlace {
    /// The statement or the body that the expression is in.
    pub fn whole(self) -> NodeId {
        let (Self::Before(whole) | Self::Instead(whole) | Self::Around(whole)) = self;
        whole
    }
}

/// The text around an expression that is to get a name.
pub(super) struct Site<'t> {
    pub tree: &'t SyntaxTree<'t>,
    pub macros: &'t [OpenedMacro],
    pub types: &'t Types<'t>,
}

impl Site<'_> {
    /// Where the text of `node` starts.
    pub fn start(&self, node: NodeId) -> usize {
        let start = self.tree.range(node).start;
        self.macros.iter().find(|m| m.in_tree == start).map_or(start, |m| m.start)
    }

    /// The place for the `let` of `expr`.
    pub fn place(&self, expr: NodeId) -> Option<LetPlace> {
        let tree = self.tree;
        let mut at = expr;
        let place = loop {
            let parent = tree.parent(at)?;
            // `#[cfg(…)]` in a statement, or in front of an expression.
            let is_conditional = tree.children(at).any(|c| tree.kind(c) == K::Attr && tree.text(c).contains("cfg"));
            if is_conditional || tree.children(parent).take_while(|&c| c != at).last().is_some_and(|c| tree.kind(c) == K::Attr) {
                return None;
            }
            match tree.kind(parent) {
                K::BlockExpr => break LetPlace::Before(at),
                // Without a `;` it gives no value, or is the last expression of the block when a `cfg` takes away what follows.
                K::ExprStmt if at == expr && !tree.own_tokens(parent).any(|(_, t)| t.kind == T::Semi) => return None,
                K::ExprStmt if at == expr => break LetPlace::Instead(parent),
                K::MatchArm | K::ClosureExpr => break LetPlace::Around(at),
                // Computed when the first operand allows it, at each turn, or when no `if` before it was taken.
                K::BinExpr if matches!(self.operator(parent).as_str(), "&&" | "||") && tree.children(parent).next() != Some(at) => return None,
                K::IfExpr if tree.kind(at) == K::IfExpr => return None,
                K::WhileExpr | K::MatchGuard => return None,
                K::ArrayExpr if self.is_length(parent, at) => return None,
                K::ArgList if self.use_by_macro(parent, at).is_some_and(|used| used.is_none()) => return None,
                K::LetStmt | K::ExprStmt | K::ArgList | K::RecordExprFieldList | K::RecordExprField => {}
                kind if kind.is_expr() => {}
                _ => return None,
            }
            at = parent;
        };
        let (earlier, _) = self.beside(expr, place.whole());
        earlier.into_iter().all(|earlier| self.can_overtake(expr, earlier)).then_some(place)
    }

    /// The operator of an expression with one, without spaces.
    pub fn operator(&self, expr: NodeId) -> String {
        self.tree.own_tokens(expr).filter(|(_, t)| !t.is_trivia()).map(|(_, t)| t.text(self.tree.src)).collect()
    }

    pub fn is_assignment(&self, expr: NodeId) -> bool {
        self.tree.kind(expr) == K::BinExpr && {
            let operator = self.operator(expr);
            operator.ends_with('=') && !matches!(operator.as_str(), "==" | "!=" | "<=" | ">=")
        }
    }

    /// Whether `part` is the length in `[value; length]`, which is known when the program is compiled.
    fn is_length(&self, array: NodeId, part: NodeId) -> bool {
        let (tree, start) = (self.tree, self.tree.range(array).start);
        let is_behind_semicolon = tree.own_tokens(array).any(|(_, t)| t.kind == T::Semi && (t.start as usize) < tree.range(part).start);
        is_behind_semicolon && !self.macros.iter().any(|m| m.in_tree == start)
    }

    /// How the macro whose arguments are `args` uses the one that `arg` is. None for the arguments of a function.
    pub fn use_by_macro(&self, args: NodeId, arg: NodeId) -> Option<Option<Use>> {
        let tree = self.tree;
        let call = tree.parent(args).filter(|&call| tree.kind(call) == K::CallExpr)?;
        let called = self.macros.iter().find(|m| m.in_tree == tree.range(call).start)?;
        Some(use_in_macro(called.name, tree.children(args).position(|c| c == arg)?))
    }
}
