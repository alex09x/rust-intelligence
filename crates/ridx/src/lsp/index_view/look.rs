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

use super::places::{character_of, Place};
use super::typed::{is_member, Same, Uses};
use crate::lsp::editing::alias_names::ParsedText;
use crate::lsp::navigation::declared::is_declared_at;
use crate::lsp::position_converter::Moved;
use crate::overlay::macro_args::is_label;
use crate::overlay::mapping::{strip_leading_whitespace_and_comments, strip_trailing_whitespace_and_comments};
use ridx_format::{raw_names, DefKind};
use ridx_syntax::{use_leaves, NodeId, SyntaxKind as K, SyntaxTree, TokenKind};
use std::ops::Range;
use std::sync::Arc;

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

/// Where a text has a name, each place with the byte that it starts at, and the text as it was parsed.
type Names = (Vec<((Place, Place), usize)>, Arc<ParsedText>);

impl Uses<'_> {
    /// The names of `moved`, the file `file`, that are spelled so, with the byte that each starts at. Not in a comment, and in a string only where that can name
    /// something.
    pub fn names(&self, (file, moved): (&str, &Moved), is_asked: impl Fn(u32, u32) -> bool) -> Option<Names> {
        let (mut found, mut start) = (Vec::new(), 0);
        for (number, line) in moved.now.split_inclusive('\n').enumerate() {
            let place = |at: usize| (number as u32, character_of(line, at));
            let names = raw_names::places(line, self.name).filter(|name| is_asked(number as u32, raw_names::columns(line, name).0));
            found.extend(names.map(|name| ((place(name.start), place(name.end)), start + name.start)));
            start += line.len();
        }
        if found.is_empty() {
            return None;
        }
        let parsed = moved.parsed(file);
        let (tree, macros) = (parsed.tree(), self.texts.macro_args_of(file, &parsed));
        let is_name = |at: usize| ridx_syntax::token_at(&tree.tokens, at as u32).is_some_and(|token| tree.tokens[token].start as usize == at);
        let in_string = |at: usize| raw_names::token_at(&moved.now, at).and_then(|name| macros.at(&name)).is_some_and(|argument| argument.literal.is_some());
        found.retain(|&(_, at)| is_name(at) || in_string(at));
        Some((found, parsed))
    }

    /// How it is told what the name at the byte `at` of `moved`, which has the tree `tree`, stands for.
    pub(super) fn look(&self, moved: &Moved, tree: &SyntaxTree<'_>, at: usize) -> Look {
        let node = tree.covering(at);
        let above: Vec<K> = std::iter::once(node).chain(tree.ancestors(node)).map(|n| tree.kind(n)).take(5).collect();
        let is_in = |kind: K| above.contains(&kind);
        let start = |node: Option<NodeId>| node.map(|node| tree.range(node).start);
        let is_alone = || {
            let of = tree.ancestors(node).find(|&n| matches!(tree.kind(n), K::RecordExprField | K::RecordPatField));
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
            // The field in `Foo { name }`, not the variable there, nor the one in `Foo { name: Some(name) }`.
            [K::Name, K::IdentPat, K::RecordPatField, ..] if self.is_kind(&[DefKind::Field]) && is_alone() => field(),
            [K::Name, K::IdentPat, ..] => Look::Pattern(at),
            [K::RecordExprField | K::RecordPatField, ..] => field(),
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

/// What is named with its type in front, or behind a dot.
pub(super) const OF_TYPES: [DefKind; 4] = [DefKind::AssocFn, DefKind::AssocConst, DefKind::AssocTy, DefKind::Field];

impl Uses<'_> {
    /// What the name at the byte `at` of `text` is when nothing tells what it stands for. Where the target cannot stand it is another one.
    /// `is_of_library`: whether the path that starts at a byte does so in a crate outside the workspace.
    pub(super) fn unknown(&self, text: &str, at: usize, is_in_macro: bool, is_of_library: impl Fn(usize) -> bool) -> Same {
        use DefKind as D;
        let end = raw_names::token_at(text, at).map_or(at, |name| name.end);
        let behind = strip_leading_whitespace_and_comments(&text[end..]).strip_prefix("::");
        let is_qualifier = behind.is_some_and(|rest| !strip_leading_whitespace_and_comments(rest).starts_with('<'));
        let is_in_path = strip_trailing_whitespace_and_comments(&text[..at]).ends_with("::");
        let has_no_names = [D::Fn, D::AssocFn, D::Const, D::Static, D::AssocConst, D::Field, D::Macro, D::Variant, D::VariantCtor];
        // `std::os::windows::io` on another platform.
        let is_of_library = || is_of_library(raw_names::path_start(text, at));
        let is_other = is_qualifier && self.is_kind(&has_no_names) || !is_in_path && !is_in_macro && self.is_kind(&OF_TYPES) || is_in_path && is_of_library();
        if is_other {
            Same::No
        } else {
            Same::Unknown
        }
    }

    /// The same for one behind a dot: `it.size()` is no field, and `it.size` no method. A macro can call what it gets.
    pub(super) fn unknown_member(&self, text: &str, at: usize, is_in_macro: bool) -> Same {
        let end = raw_names::token_at(text, at).map_or(at, |name| name.end);
        let behind = strip_leading_whitespace_and_comments(&text[end..]);
        let is_called = behind.starts_with('(') || behind.starts_with("::");
        if is_called && self.is_kind(&[DefKind::Field]) || !is_called && !is_in_macro && self.is_kind(&[DefKind::AssocFn]) {
            Same::No
        } else {
            Same::Unknown
        }
    }
}

/// What is between the brackets of the macro calls in the code of `tree`, but for those of the standard library by `is_of_std`: what such a macro does with that is
/// not known. It can leave it out.
pub(super) fn unknown_calls(tree: &SyntaxTree<'_>, is_of_std: impl Fn(&str) -> bool) -> Vec<Range<usize>> {
    use TokenKind as T;
    let tokens: Vec<_> = tree.tokens.iter().filter(|token| !token.is_trivia()).collect();
    let word =
        |at: Option<usize>| at.and_then(|at| tokens.get(at)).filter(|token| matches!(token.kind, T::Ident | T::RawIdent)).map(|token| raw_names::of_token(token.text(tree.src)));
    // `std::println!` is one of them, and `log::println!` is not.
    let is_known = |name: usize, word_there: &str| {
        let is_in_path = name > 0 && tokens[name - 1].kind == T::Colon;
        is_of_std(word_there) && (!is_in_path || matches!(word(name.checked_sub(3)), Some("std" | "core" | "alloc")))
    };
    let (mut open, mut found) = (Vec::new(), Vec::new());
    for (number, token) in tokens.iter().enumerate() {
        match token.kind {
            T::LParen | T::LBracket | T::LBrace => {
                let name = number.checked_sub(2).filter(|&name| tokens[name + 1].kind == T::Bang);
                open.push(word(name).zip(name).filter(|(word, name)| !is_known(*name, word)).map(|_| token.end as usize));
            }
            T::RParen | T::RBracket | T::RBrace => found.extend(open.pop().flatten().map(|start| start..token.start as usize)),
            _ => {}
        }
    }
    found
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
