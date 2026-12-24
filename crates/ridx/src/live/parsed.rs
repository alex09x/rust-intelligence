/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A text of a file with its syntax tree and what it has in common with the text that was indexed.

use std::ops::Deref;
use std::sync::{Arc, Mutex};

use ridx_syntax::name_res::FileId;
use ridx_syntax::tree::Node;
use ridx_syntax::{parse, parse_for_offset, SyntaxTree, Token};

use super::kept::Kept;
use super::meta::LineIndex;
use super::places::Places;
use super::v5_ty_tables::fnv1a_str;

/// The [`CachedParsed::text_hash`] of the text that was indexed.
pub(crate) const AS_INDEXED: u64 = u64::MAX;

/// A text of a file, parsed.
pub(crate) struct CachedParsed {
    pub file: FileId,
    pub text_hash: u64,
    pub src: Arc<String>,
    pub lines: LineIndex,
    bufs: Mutex<(Vec<Token>, Vec<Node>)>,
    /// The byte the text was parsed around, and the bytes of the item there. None when all of it was parsed.
    focus: Option<(u32, (u32, u32))>,
    /// Where its tokens are in the text that the definitions of its items were read from.
    pub places: Places,
    /// Whether that is the text that was indexed: the index knows its definitions by their places there.
    pub has_indexed_items: bool,
    /// The items that it has in common with that text, when it has others too.
    pub kept: Option<Kept>,
}

impl CachedParsed {
    /// The file as it was indexed. With `focus`, only what is around that byte is parsed in full.
    pub fn indexed(file: FileId, src: Arc<String>, lines: LineIndex, focus: Option<u32>) -> Self {
        let (st, item) = focus.map_or_else(|| (parse(&src), None), |at| parse_for_offset(&src, at));
        let SyntaxTree { tokens, nodes, .. } = st;
        let places = Places::same(src.len());
        Self { file, text_hash: AS_INDEXED, src, lines, bufs: Mutex::new((tokens, nodes)), focus: focus.zip(item), places, has_indexed_items: true, kept: None }
    }

    /// The file with another text than `known`, the one that the definitions of its items were read from.
    pub fn edited(text: String, known: &Self) -> Self {
        let (text_hash, lines, st) = (fnv1a_str(&text), LineIndex::new(&text), parse(&text));
        let places = Places::between(&st, &known.tree());
        let SyntaxTree { tokens, nodes, .. } = st;
        Self {
            file: known.file,
            text_hash,
            src: Arc::new(text),
            lines,
            bufs: Mutex::new((tokens, nodes)),
            focus: None,
            has_indexed_items: known.has_indexed_items && places.is_some(),
            places: places.unwrap_or_default(),
            kept: None,
        }
    }

    /// With what it has kept of `indexed`, the text that was indexed.
    pub fn beside(mut self, indexed: &Self) -> Self {
        if !self.has_indexed_items {
            let kept = Kept::between(&self.tree(), &indexed.tree());
            self.kept = Some(kept);
        }
        self
    }

    pub fn is_indexed(&self) -> bool {
        self.text_hash == AS_INDEXED
    }

    /// Whether what was parsed is enough for a question about the byte `at`, or about the whole file.
    pub fn is_enough(&self, at: Option<u32>) -> bool {
        self.focus.is_none_or(|(_, (start, end))| at.is_some_and(|at| start <= at && at <= end))
    }

    /// The syntax tree, lent out until the lease ends. A second one at the same time is parsed anew, the same way.
    pub fn tree(&self) -> TreeLease<'_> {
        let (tokens, nodes) = std::mem::take(&mut *self.bufs.lock().unwrap_or_else(|e| e.into_inner()));
        if !nodes.is_empty() || self.src.is_empty() {
            return TreeLease { owner: Some(&self.bufs), st: SyntaxTree { src: &self.src, tokens, nodes } };
        }
        TreeLease { owner: None, st: self.focus.map_or_else(|| parse(&self.src), |(at, _)| parse_for_offset(&self.src, at).0) }
    }
}

pub(crate) struct TreeLease<'a> {
    owner: Option<&'a Mutex<(Vec<Token>, Vec<Node>)>>,
    st: SyntaxTree<'a>,
}

impl<'a> Deref for TreeLease<'a> {
    type Target = SyntaxTree<'a>;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.st
    }
}

impl Drop for TreeLease<'_> {
    #[inline]
    fn drop(&mut self) {
        if let Some(m) = self.owner.take() {
            *m.lock().unwrap_or_else(|e| e.into_inner()) = (std::mem::take(&mut self.st.tokens), std::mem::take(&mut self.st.nodes));
        }
    }
}
