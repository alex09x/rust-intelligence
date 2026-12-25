/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a `use` brings in, one by one.

use crate::{NodeId, SyntaxTree, Token};
use core::ops::Range;

/// One path of a `use`: `a::b::c as d` of `use a::{b::{c as d, self}, e::*};`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UseLeaf {
    /// The places of the names of its path, those before the braces around it first. `self` in braces is one of them.
    pub path: Vec<Range<usize>>,
    /// The name behind `as`, or `_`.
    pub alias: Option<Range<usize>>,
    pub is_glob: bool,
}

/// The paths of the `use` item `item`.
pub fn use_leaves(tree: &SyntaxTree<'_>, item: NodeId) -> Vec<UseLeaf> {
    // An attribute in front can have the word too.
    let own = tree.own_tokens(item).find(|(_, token)| token.text(tree.src) == "use").map_or(0, |(_, token)| token.start);
    let tokens = tree.tokens_of(item);
    leaves_of(tree.src, &tokens[tokens.partition_point(|token| token.start < own)..])
}

/// The paths of each `use …;` in the tokens of `node`, a call such as `cfg_if! { … }`: nothing of it is parsed.
pub fn use_leaves_in_tokens(tree: &SyntaxTree<'_>, node: NodeId) -> Vec<UseLeaf> {
    let tokens = tree.tokens_of(node);
    let starts = tokens.iter().enumerate().filter(|(_, token)| token.text(tree.src) == "use");
    starts.flat_map(|(at, _)| leaves_of(tree.src, &tokens[at..])).collect()
}

/// Those of the first `use` in `tokens`.
fn leaves_of(src: &str, tokens: &[Token]) -> Vec<UseLeaf> {
    let words = tokens.iter().filter(|token| !token.is_trivia()).map(|token| token.range());
    let words: Vec<Range<usize>> = words.skip_while(|word| &src[word.clone()] != "use").skip(1).take_while(|word| &src[word.clone()] != ";").collect();
    let mut reader = Reader { src, words: &words, prefix: Vec::new(), leaves: Vec::new() };
    reader.tree();
    reader.leaves
}

struct Reader<'t> {
    src: &'t str,
    words: &'t [Range<usize>],
    prefix: Vec<Range<usize>>,
    leaves: Vec<UseLeaf>,
}

impl Reader<'_> {
    fn next(&self) -> &str {
        self.words.first().map_or("", |word| &self.src[word.clone()])
    }

    fn take(&mut self) -> Option<Range<usize>> {
        let (first, rest) = self.words.split_first()?;
        self.words = rest;
        Some(first.clone())
    }

    /// Reads one path, with all that is in braces at its end.
    fn tree(&mut self) {
        let depth = self.prefix.len();
        loop {
            match self.next() {
                // `$crate::a` in a macro.
                ":" | "$" => drop(self.take()),
                "{" => {
                    self.take();
                    while !matches!(self.next(), "}" | "") {
                        let before = self.words.len();
                        self.tree();
                        // A comma, or something that is none of a `use`.
                        if self.next() == "," || self.words.len() == before {
                            self.take();
                        }
                    }
                    self.take();
                    break;
                }
                "*" => {
                    self.take();
                    self.leaves.push(UseLeaf { path: self.prefix.clone(), alias: None, is_glob: true });
                    break;
                }
                word if word.starts_with(crate::is_ident_start_char) => {
                    let word = self.take();
                    self.prefix.extend(word);
                    if self.next() == ":" {
                        continue;
                    }
                    let alias = if self.next() == "as" {
                        self.take();
                        self.take()
                    } else {
                        None
                    };
                    self.leaves.push(UseLeaf { path: self.prefix.clone(), alias, is_glob: false });
                    break;
                }
                _ => break,
            }
        }
        self.prefix.truncate(depth);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SyntaxKind;

    fn shown(text: &str, leaves: Vec<UseLeaf>) -> Vec<String> {
        let name = |place: &Range<usize>| &text[place.clone()];
        let shown = |leaf: UseLeaf| {
            let path: Vec<&str> = leaf.path.iter().map(name).collect();
            format!("{}{}{}", path.join("::"), if leaf.is_glob { "::*" } else { "" }, leaf.alias.as_ref().map_or(String::new(), |alias| format!(" as {}", name(alias))))
        };
        leaves.into_iter().map(shown).collect()
    }

    fn leaves(text: &str) -> Vec<String> {
        let tree = crate::parse(text);
        let item = tree.children(tree.root()).find(|&item| tree.kind(item) == SyntaxKind::Use).unwrap_or_else(|| panic!("no `use` in {text}"));
        shown(text, use_leaves(&tree, item))
    }

    #[test]
    fn an_attribute_in_front_can_have_the_word() {
        assert_eq!(leaves("#[cfg_attr(any(), doc(use))]\npub use store::Record as Item;"), ["store::Record as Item"]);
    }

    #[test]
    fn a_use_in_the_call_of_a_macro_is_read_too() {
        let text = "cfg_if! {\n    if #[cfg(a)] { mod sse; pub(crate) use sse as imp; } else { use a::{b as c, d}; }\n}";
        let tree = crate::parse(text);
        let call = tree.children(tree.root()).find(|&item| tree.kind(item) == SyntaxKind::MacroCall).unwrap();
        assert_eq!(shown(text, use_leaves_in_tokens(&tree, call)), ["sse as imp", "a::b as c", "a::d"]);
    }

    #[test]
    fn a_use_is_read_path_by_path() {
        for (text, expected) in [
            ("use a;", &["a"][..]),
            ("use ::a::b as c;", &["a::b as c"]),
            ("#[cfg(x)]\npub(crate) use a::r#type as r#gen;", &["a::r#type as r#gen"]),
            ("pub(in crate::a) use b::c;", &["b::c"]),
            ("use a::{b::{c as d, self}, e::*, self as f, g /* so */ as _,};", &["a::b::c as d", "a::b::self", "a::e::*", "a::self as f", "a::g as _"]),
            ("use {a, b::{}, crate::c};", &["a", "crate::c"]),
            ("use a::{{b}, {c, d as e}};", &["a::b", "a::c", "a::d as e"]),
            ("use a::*;", &["a::*"]),
            ("use self::super::a;", &["self::super::a"]),
            ("use a::{b, ;", &["a::b"]),
            ("use a::{1, b};", &["a::b"]),
            ("use a::", &[]),
            ("use $crate::a;", &["crate::a"]),
        ] {
            assert_eq!(leaves(text), expected, "{text}");
        }
    }
}
