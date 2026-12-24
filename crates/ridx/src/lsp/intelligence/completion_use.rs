/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A name typed in a `use`: the first of a path, or one that goes on from a path, which can stand before a group of names
//! (`use std::{io, fm`), lines above.

use crate::lsp::editing::action_parse::ends_with_keyword;
use ridx_format::raw_names;

/// What a name typed in a `use` is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InUse {
    /// The first name of a path.
    Start,
    /// The next name after `path`, the names up to its last `::`, which ends at the byte `end` of the text.
    After { path: String, end: usize },
    /// The new name that `as` gives.
    Alias,
}

/// Where the tree of the `use` item around the byte `offset` of `code` starts: between it and the keyword before it stands only what
/// such a tree can hold (`use a::{b::{c}, d`). `code` is a text without its comments and strings (see
/// [`mask_comments_and_strings`]).
///
/// [`mask_comments_and_strings`]: crate::lsp::editing::action_parse::mask_comments_and_strings
fn tree_around(code: &str, offset: usize) -> Option<usize> {
    let head = &code[..offset.min(code.len())];
    let of_a_tree = |c: char| c.is_alphanumeric() || c.is_whitespace() || matches!(c, '_' | '#' | ':' | ',' | '*' | '{' | '}');
    let from = head.char_indices().rev().take_while(|&(_, c)| of_a_tree(c)).last().map_or(head.len(), |(at, _)| at);
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '#';
    let is_keyword = |at: usize| !head[..at].ends_with(is_word) && !head[at + 3..].starts_with(is_word);
    let at = head[from..].rmatch_indices("use").map(|(at, _)| from + at).find(|&at| is_keyword(at))?;
    let before = head[from.max(head[..at].rfind('\n').map_or(0, |end| end + 1))..at].trim_end();
    (before.is_empty() || before.ends_with(['{', '}']) || ends_with_keyword(before, "pub")).then_some(at + 3)
}

/// Whether the byte `offset` of `code` is inside a `use` item.
pub fn in_use_item(code: &str, offset: usize) -> bool {
    tree_around(code, offset).is_some()
}

/// What the name that starts at the byte `at` is in the `use` item around it. `None` outside of one.
pub(super) fn name_in_use(code: &str, at: usize) -> Option<InUse> {
    let start = tree_around(code, at)?;
    let tree = &code[start..at];
    // The path being read and the byte its last `::` ends at, and those before each group that is open.
    let (mut path, mut end, mut groups) = (String::new(), start, Vec::new());
    let (mut names, mut i) = (raw_names::tokens(tree).peekable(), 0);
    while let Some(c) = tree[i..].chars().next() {
        if let Some(name) = names.next_if(|name| name.start == i) {
            path.push_str(raw_names::of_token(&tree[name.clone()]));
            i = name.end;
            continue;
        }
        match c {
            ':' if tree[i..].starts_with("::") => {
                path.push_str("::");
                i += 1;
                end = start + i + 1;
            }
            '{' => groups.push((path.clone(), end)),
            ',' => (path, end) = groups.last().cloned().unwrap_or((String::new(), start)),
            '}' => drop(groups.pop()),
            _ => {}
        }
        i += c.len_utf8();
    }
    if !path.is_empty() && !path.ends_with("::") {
        return Some(InUse::Alias);
    }
    Some(if path.is_empty() { InUse::Start } else { InUse::After { path, end } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_cursor(text: &str) -> Option<InUse> {
        let at = text.find('¦').expect("a place");
        name_in_use(&text.replace('¦', ""), at)
    }

    #[test]
    fn a_name_in_a_use_goes_on_from_the_path_before_its_group() {
        for start in ["use ¦", "pub use ¦;", "pub(crate) use ¦", "use {¦}", "use {std::fmt, ¦", "fn f() { use ¦", "mod a {}\nuse ¦;\nfn b() {}", "use a::b;\nuse ¦"] {
            assert_eq!(at_cursor(start), Some(InUse::Start), "{start}");
        }
        let after = |text: &str| match at_cursor(text) {
            Some(InUse::After { path, end }) => {
                assert!(text.replace('¦', "")[..end].ends_with("::"), "{text}");
                path
            }
            other => panic!("{text}: {other:?}"),
        };
        for (text, path) in [
            ("use std::¦", "std::"),
            ("use std::{¦}", "std::"),
            ("use std::{io, ¦}", "std::"),
            ("use std::{\n    io::{self, Read as _},\n    ¦\n};", "std::"),
            ("use std::{io::{self, ¦", "std::io::"),
            ("use std::{\n    fmt::¦", "std::fmt::"),
            ("use {std::fmt, one::{¦", "one::"),
            ("pub(super) use super::r#type::{r#made::¦", "super::r#type::made::"),
            ("use ::¦", "::"),
        ] {
            assert_eq!(after(text), path, "{text}");
        }
        assert_eq!(at_cursor("use std::fmt as ¦"), Some(InUse::Alias));
        for outside in ["fn f() { ¦", "use a::b; ¦", "use a::b;\n¦", "let because = ¦", "fn use_it() { a, ¦", "r#use ¦"] {
            assert_eq!(at_cursor(outside), None, "{outside}");
        }
    }
}
