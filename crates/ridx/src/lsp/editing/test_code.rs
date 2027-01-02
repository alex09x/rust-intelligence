/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which code of a crate only its unit tests have, and which the tests do not have.

use crate::lsp::index_view::conditions::{conditions_around, of_cfgs, Condition, Macros};
use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::{NodeId, SyntaxKind, SyntaxTree, TokenKind};
use std::ops::Range;

/// Whether the two builds of a crate have some code. `None` where it is up to other flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::lsp) struct Builds {
    with_tests: Option<bool>,
    without: Option<bool>,
}

impl Builds {
    pub const ALL: Self = Self { with_tests: Some(true), without: Some(true) };

    /// Of code with these conditions.
    fn of(conditions: impl IntoIterator<Item = Condition>, is_test: bool) -> Self {
        let all = Condition::All(conditions.into_iter().collect());
        Self { with_tests: all.holds_in(true), without: if is_test { Some(false) } else { all.holds_in(false) } }
    }

    /// Whether the build with the tests has it, or the one without: `None` for both.
    pub fn has(self, is_with_tests: Option<bool>) -> Option<bool> {
        match is_with_tests {
            Some(true) => self.with_tests,
            Some(false) => self.without,
            None => self.with_tests.filter(|_| self.with_tests == self.without),
        }
    }

    /// Which of the two can have it: the one with the tests, or the one without. `None` for both.
    pub fn only(self) -> Option<bool> {
        match (self.with_tests, self.without) {
            (Some(false), _) => Some(false),
            (_, Some(false)) => Some(true),
            _ => None,
        }
    }

    fn is_for_tests(self) -> bool {
        self.with_tests != self.without && self.with_tests != Some(false) && self.without != Some(true)
    }
}

/// Which builds have `node`, as far as its own attributes tell.
pub(in crate::lsp) fn builds_of(tree: &SyntaxTree<'_>, node: NodeId) -> Builds {
    let all: Vec<NodeId> = attributes(tree, node).collect();
    if all.is_empty() {
        return Builds::ALL;
    }
    Builds::of(all.iter().flat_map(|&attribute| of_cfgs(tree.src, tree.tokens_of(attribute))), all.iter().any(|&attribute| is_test(tree, attribute)))
}

/// Which builds have the code at `byte`, by all that it is in.
pub(in crate::lsp) fn builds_at(tree: &SyntaxTree<'_>, byte: usize) -> Builds {
    let node = tree.covering(byte);
    let is_test = std::iter::once(node).chain(tree.ancestors(node)).flat_map(|node| attributes(tree, node)).any(|attribute| is_test(tree, attribute));
    Builds::of(conditions_around(tree, byte, &Macros::new()), is_test)
}

/// Whether only the tests of the crate have the code at `byte`: what it is in has `#[cfg(test)]`, `#[test]` or an attribute like it, as
/// `#[tokio::test]` or `#[bench]`.
pub(in crate::lsp) fn is_for_tests(tree: &SyntaxTree<'_>, byte: usize) -> bool {
    let node = tree.covering(byte);
    let of = std::iter::once(node).chain(tree.ancestors(node));
    of.flat_map(|node| attributes(tree, node)).any(|attribute| tells_of_tests(tree, attribute))
}

/// The code that [is for tests](is_for_tests), each part with its attribute.
pub(in crate::lsp) fn parts_for_tests(tree: &SyntaxTree<'_>) -> Vec<Range<usize>> {
    let all = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == SyntaxKind::Attr && tells_of_tests(tree, node));
    let part = |attribute: NodeId| {
        let (of, own) = (tree.parent(attribute)?, tree.range(attribute));
        // That of a statement is in front of it.
        let statement = || tree.children(of).find(|&node| tree.range(node).start >= own.end && tree.kind(node) != SyntaxKind::Attr);
        Some(if tree.kind(of) == SyntaxKind::BlockExpr { own.start..tree.range(statement()?).end } else { tree.range(of) })
    };
    all.filter_map(part).collect()
}

/// The attributes of `node`: in it, or in front of a statement.
fn attributes<'t>(tree: &'t SyntaxTree<'_>, node: NodeId) -> impl Iterator<Item = NodeId> + 't {
    let is_attribute = |&node: &NodeId| tree.kind(node) == SyntaxKind::Attr;
    let block = tree.parent(node).filter(|&of| tree.kind(of) == SyntaxKind::BlockExpr && !is_attribute(&node));
    let mut before = Vec::new();
    for part in block.into_iter().flat_map(|block| tree.children(block)).take_while(|&part| part != node) {
        if is_attribute(&part) {
            before.push(part);
        } else {
            before.clear();
        }
    }
    before.into_iter().chain(tree.children(node).filter(is_attribute))
}

fn words_of<'t>(tree: &SyntaxTree<'t>, attribute: NodeId) -> Vec<&'t str> {
    let words = tree.tokens_of(attribute).iter().filter(|token| matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent));
    words.map(|token| norm_ident(token.text(tree.src))).collect()
}

fn tells_of_tests(tree: &SyntaxTree<'_>, attribute: NodeId) -> bool {
    let words = words_of(tree, attribute);
    match words.first() {
        Some(&"cfg") => words.contains(&"test") && Builds::of(of_cfgs(tree.src, tree.tokens_of(attribute)), false).is_for_tests(),
        Some(&"cfg_attr") => words.contains(&"test"),
        _ => is_test(tree, attribute),
    }
}

/// Whether `attribute` is `#[test]`, or one like it by the last name of its path: what follows is in brackets.
fn is_test(tree: &SyntaxTree<'_>, attribute: NodeId) -> bool {
    path_of(tree, attribute).is_some_and(|name| name.contains("test") || name == "bench")
}

/// The last name in the path of an attribute.
fn path_of<'t>(tree: &SyntaxTree<'t>, attribute: NodeId) -> Option<&'t str> {
    let tokens = tree.tokens_of(attribute).iter().filter(|token| !token.is_trivia());
    let path = tokens.skip_while(|token| !matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent));
    let names = path.take_while(|token| matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent | TokenKind::Colon));
    names.filter(|token| token.kind != TokenKind::Colon).last().map(|token| norm_ident(token.text(tree.src)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_for_tests_has_an_attribute_that_says_so() {
        let text = "fn a() { x0(); }\n#[test]\nfn b() { x1(); }\n#[cfg(test)]\nmod tests {\n    fn c() { x1(); }\n    #[tokio::test(flavor = \"m\")]\n    async fn d() { x1(); }\n}\n\
                    #[cfg(windows)]\nfn e() { x0(); }\n#[doc(alias = \"test\")]\nfn f() { x0(); }\n#[inline(never)]\n#[bench]\nfn g(b: &mut B) { x1(); }\n#[cfg(all(test, unix))]\nuse x1;\n\
                    #[cfg(r#test)]\nfn h() { x1(); }\n#[r#test]\nfn i() { x1(); }\n#[cfg(not(test))]\nfn j() { x0(); }\n#[cfg(any(test, unix))]\nfn k() { x1(); }\n\
                    #[cfg(any(not(test), unix))]\nfn l() { x0(); }\n";
        let tree = ridx_syntax::parse(text);
        for (at, name) in text.match_indices('x').filter(|(at, _)| text[at + 1..].starts_with(['0', '1'])) {
            assert_eq!(is_for_tests(&tree, at), &text[at + 1..at + 2] == "1", "{name} at {at}: {}", &text[at.saturating_sub(20)..at + 2]);
        }
    }

    /// Of the build with the tests and of the one without: `+` has the code, `-` has it not, and `?` can have it.
    #[test]
    fn a_condition_tells_which_builds_have_the_code() {
        for (attributes, expected) in [
            ("", "++"),
            ("#[cfg(test)]", "+-"),
            ("#[cfg(not(test))]", "-+"),
            ("#[test]", "+-"),
            ("#[test] #[cfg(unix)]", "?-"),
            ("#[cfg(unix)]", "??"),
            ("#[cfg(all(test, unix))]", "?-"),
            ("#[cfg(any(test, unix))]", "+?"),
            ("#[cfg(not(any(test, unix)))]", "-?"),
            ("#[cfg(any())]", "--"),
            ("#[cfg_attr(unix, cfg(any()))]", "??"),
            ("#[cfg_attr(test, cfg(unix))]", "?+"),
            ("#[cfg_attr(docsrs, doc(cfg(unix)))] #[inline]", "++"),
        ] {
            let text = format!("{attributes} fn a() {{ x(); }}");
            let (tree, at) = (ridx_syntax::parse(&text), text.find("x()").unwrap());
            let item = tree.covering_of(at, SyntaxKind::Fn).unwrap();
            let say = |builds: Builds| [builds.has(Some(true)), builds.has(Some(false))].map(|has| has.map_or("?", |has| if has { "+" } else { "-" })).concat();
            assert_eq!((say(builds_of(&tree, item)), say(builds_at(&tree, at))), (expected.to_string(), expected.to_string()), "{attributes}");
            let text = format!("fn a() {{ #![allow(unused)] y(); {attributes} use x::y; z(); }}");
            let (tree, at) = (ridx_syntax::parse(&text), text.find("x::").unwrap());
            assert_eq!(say(builds_of(&tree, tree.covering_of(at, SyntaxKind::Use).unwrap())), expected, "{attributes}");
            let parts: Vec<&str> = parts_for_tests(&tree).into_iter().map(|part| &text[part]).collect();
            assert!(parts.iter().all(|part| part.starts_with("#[") && part.ends_with("use x::y;")), "{parts:?}");
        }
    }
}
