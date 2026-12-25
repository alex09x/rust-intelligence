/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which code of a crate only its unit tests have.

use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::{SyntaxKind, SyntaxTree, TokenKind};

/// Whether only the tests of the crate have the code at `byte`: what it is in has `#[cfg(test)]`, `#[test]` or an attribute like it, as
/// `#[tokio::test]` or `#[bench]`.
pub(in crate::lsp) fn is_for_tests(tree: &SyntaxTree<'_>, byte: usize) -> bool {
    let node = tree.covering(byte);
    let of = std::iter::once(node).chain(tree.ancestors(node));
    of.flat_map(|node| tree.children(node)).filter(|&child| tree.kind(child) == SyntaxKind::Attr).any(|attribute| {
        let tokens = tree.tokens_of(attribute).iter().filter(|token| !token.is_trivia());
        let words: Vec<&str> = tokens.filter(|token| matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent)).map(|token| norm_ident(token.text(tree.src))).collect();
        match words.first() {
            Some(&("cfg" | "cfg_attr")) => words.contains(&"test"),
            // The last name of its path: what follows is in brackets.
            _ => path_of(tree, attribute).is_some_and(|name| name.contains("test") || name == "bench"),
        }
    })
}

/// The last name in the path of an attribute.
fn path_of<'t>(tree: &SyntaxTree<'t>, attribute: ridx_syntax::NodeId) -> Option<&'t str> {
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
                    #[cfg(r#test)]\nfn h() { x1(); }\n#[r#test]\nfn i() { x1(); }\n";
        let tree = ridx_syntax::parse(text);
        for (at, name) in text.match_indices('x').filter(|(at, _)| text[at + 1..].starts_with(['0', '1'])) {
            assert_eq!(is_for_tests(&tree, at), &text[at + 1..at + 2] == "1", "{name} at {at}: {}", &text[at.saturating_sub(20)..at + 2]);
        }
    }
}
