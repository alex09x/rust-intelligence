/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A syntax tree that is kept with its text.

use std::sync::Arc;

use crate::SyntaxTree;

pub struct OwnedTree {
    tree: SyntaxTree<'static>,
    /// What `tree` points into.
    _text: Arc<String>,
}

impl OwnedTree {
    /// The tree that `parse` makes of `text`.
    pub fn new(text: Arc<String>, parse: impl for<'t> FnOnce(&'t str) -> SyntaxTree<'t>) -> Self {
        // SAFETY: the characters of a string behind an `Arc` stay where they are, unchanged, while there is an `Arc` to it, and this
        // struct has one for as long as the tree. `tree` gives the tree out for no longer than the struct is borrowed.
        let src: &'static str = unsafe { &*std::ptr::from_ref::<str>(text.as_str()) };
        Self { tree: parse(src), _text: text }
    }

    pub fn tree(&self) -> &SyntaxTree<'_> {
        &self.tree
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse, SyntaxKind as K};

    #[test]
    fn the_tree_outlives_the_other_owners_of_its_text() {
        let text = Arc::new("fn first() {}\nfn second() {}\n".to_string());
        let kept = OwnedTree::new(Arc::clone(&text), parse);
        drop(text);
        let moved = Box::new(kept);
        let tree = moved.tree();
        let names: Vec<&str> = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::Name).map(|node| tree.text(node)).collect();
        assert_eq!(names, ["first", "second"]);
    }
}
