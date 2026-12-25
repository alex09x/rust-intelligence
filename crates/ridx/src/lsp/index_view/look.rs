/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! How it is told what a name in new text is: its place in the syntax tree says whether it declares something, stands for something or belongs
//! to something else.

use super::typed::{is_member, Same, Uses};
use crate::lsp::navigation::declared::is_declared_at;
use crate::lsp::position_converter::Moved;
use crate::overlay::macro_args::is_label;
use ridx_format::{raw_names, DefKind};
use ridx_syntax::{use_leaves, NodeId, SyntaxKind as K, SyntaxTree, TokenKind};

/// How it is told what a name in new text is.
pub(super) enum Look {
    Known(Same),
    /// By what it stands for.
    Name(usize),
    /// The same. It is another name when that is not known.
    IfKnown(usize),
    /// The same, for one in a string.
    Captured(usize),
    /// The same. It declares a variable when it stands for nothing.
    Pattern(usize),
    /// By the type of what is before the dot.
    Member(usize),
    /// By the item, named there, whose field or type it is.
    PartOf(Option<usize>),
    /// The name of a declaration.
    Declared(usize),
}

impl Uses<'_> {
    /// How it is told what the name at the byte `at` of `moved`, which has the tree `tree`, stands for.
    pub(super) fn look(&self, moved: &Moved, tree: &SyntaxTree<'_>, at: usize) -> Look {
        let node = tree.covering(at);
        let above: Vec<K> = std::iter::once(node).chain(tree.ancestors(node)).map(|n| tree.kind(n)).take(5).collect();
        let is_in = |kind: K| above.contains(&kind);
        let start = |node: Option<NodeId>| node.map(|node| tree.range(node).start);
        let is_alone = || {
            let of = tree.ancestors(node).find(|&n| tree.kind(n) == K::RecordExprField);
            of.is_some_and(|field| tree.own_tokens(field).all(|(_, token)| token.kind != TokenKind::Colon))
        };
        // The struct of the braces that a field stands in.
        let field = || {
            let of = tree.ancestors(node).find(|&n| matches!(tree.kind(n), K::RecordExpr | K::RecordPat)).and_then(|record| tree.child(record, K::Path));
            let of = of.and_then(|path| tree.children(path).last());
            if self.is_kind(&[DefKind::Field]) {
                Look::PartOf(start(of))
            } else {
                Look::Known(Same::No)
            }
        };
        match above.as_slice() {
            // `Item` of `Iterator<Item = u8>`.
            [K::Name, K::AssocTypeArg, ..] => Look::PartOf(start(tree.ancestors(node).find(|&n| tree.kind(n) == K::PathSegment))),
            [K::Name, K::IdentPat, ..] if !is_in(K::RecordPatField) => Look::Pattern(at),
            [K::Name, K::IdentPat, ..] | [K::RecordExprField | K::RecordPatField, ..] => field(),
            // `Foo { name }` is the field and the variable.
            [K::PathSegment, K::Path, K::PathExpr, K::RecordExprField, ..] if self.is_kind(&[DefKind::Field]) && is_alone() => field(),
            _ if is_member(&moved.now, at) => {
                if self.is_kind(&[DefKind::Field, DefKind::AssocFn]) {
                    Look::Member(at)
                } else {
                    Look::Known(Same::No)
                }
            }
            [K::Name, ..] => Look::Declared(at),
            [K::TokenTree, K::Struct | K::Enum | K::Union | K::FnPtrType, ..] => look_in_body(tree, node, at),
            _ if is_in(K::Attr) && !self.is_kind(&[DefKind::Macro, DefKind::Mod]) => Look::Known(Same::No),
            // `clone_fields!(size);` in an `impl` can have the names of fields.
            [K::TokenTree, K::MacroCall, K::ItemList, ..] if self.is_kind(&[DefKind::Field]) => Look::Known(Same::Unknown),
            // Behind `as` it is the item in front.
            _ => {
                let item = std::iter::once(node).chain(tree.ancestors(node)).find(|&n| tree.kind(n) == K::Use);
                let leaves = item.map(|item| use_leaves(tree, item)).unwrap_or_default();
                let given = leaves.iter().find(|leaf| leaf.alias.as_ref().is_some_and(|alias| alias.start == at)).and_then(|leaf| leaf.path.last());
                Look::Name(given.map_or(at, |item| item.start))
            }
        }
    }
}

/// The same for the name at the byte `at` between the brackets of `body`: the parts of a struct or an enum are not parsed, and neither are
/// the parameters of a function pointer.
fn look_in_body(tree: &SyntaxTree<'_>, body: NodeId, at: usize) -> Look {
    let name = raw_names::token_at(tree.src, at).unwrap_or(at..at);
    if is_declared_at(tree, at) {
        Look::Declared(at)
    } else if is_label(&tree.src[name.end..]) || is_in_attribute(tree, body, at) {
        Look::Known(Same::No)
    } else {
        Look::Name(at)
    }
}

/// Whether the byte `at` is in an attribute of a part of `body`: `#[serde(default)]`.
fn is_in_attribute(tree: &SyntaxTree<'_>, body: NodeId, at: usize) -> bool {
    // How many brackets are open, and how many were when the attribute began.
    let (mut depth, mut attribute, mut before) = (0, None, None);
    for token in tree.tokens_of(body).iter().filter(|token| !token.is_trivia()).take_while(|token| token.start as usize <= at) {
        match token.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => {
                if token.kind == TokenKind::LBracket && before == Some(TokenKind::Hash) && attribute.is_none() {
                    attribute = Some(depth);
                }
                depth += 1;
            }
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                depth -= 1;
                attribute = attribute.filter(|&outer| depth > outer);
            }
            _ => {}
        }
        before = Some(token.kind);
    }
    attribute.is_some()
}
