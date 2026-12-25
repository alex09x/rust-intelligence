/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where the tokens of a file's text are in another text of it. The definitions of the index are known by their places in
//! the text that was indexed, and those of new items by the places they had when they were read.

use std::ops::Range;

use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, TokenKind};

/// The places that two texts with the same items have in common, in the order of the text.
#[derive(Debug, Default)]
pub(crate) struct Places(Vec<Run>);

/// Tokens in a row that the other text has too, in bytes: `start..end` here are those from `there` on.
#[derive(Debug)]
struct Run {
    start: u32,
    end: u32,
    there: u32,
}

impl Places {
    /// Those of a text of `len` bytes in itself.
    pub fn same(len: usize) -> Self {
        Self(vec![Run { start: 0, end: len as u32, there: 0 }])
    }

    /// Where the tokens of `text` are in `other`, if the two differ in the bodies of functions only. In a body that was edited
    /// the tokens before and after the edit have a place. None has when the edit is in an item inside of the body, or in a
    /// `use`: what the items there are called and made of may be something else now.
    pub fn between(text: &SyntaxTree<'_>, other: &SyntaxTree<'_>) -> Option<Self> {
        Self::between_tokens(&Tokens::of_node(text, text.root()), &Tokens::of_node(other, other.root()))
    }

    /// The same for a part of each text.
    pub(super) fn between_tokens(here: &Tokens<'_, '_>, there: &Tokens<'_, '_>) -> Option<Self> {
        if here.bodies.len() != there.bodies.len() {
            return None;
        }
        let mut places = Self::default();
        let (mut i, mut j) = (0, 0);
        for n in 0..=here.bodies.len() {
            // All tokens up to the next body, or to the end.
            let (a, b) = (here.body(n), there.body(n));
            let len = a.start - i;
            if b.start - j != len || here.equal(i..a.start, there, j..b.start) != len {
                return None;
            }
            places.add(here, i, there, j, len);
            let before = here.equal(a.clone(), there, b.clone());
            let after = here.equal((a.start + before..a.end).rev(), there, (b.start + before..b.end).rev());
            let edited = a.start + before..a.end - after;
            if (before == a.len() && before == b.len()) || !here.has_item_around(n, &edited) {
                places.add(here, a.start, there, b.start, before);
                places.add(here, edited.end, there, b.end - after, after);
            }
            (i, j) = (a.end, b.end);
        }
        Some(places)
    }

    /// `len` tokens from the number `i` of `here` on are those from `j` on of `there`.
    fn add(&mut self, here: &Tokens<'_, '_>, i: usize, there: &Tokens<'_, '_>, j: usize, len: usize) {
        let mut run: Option<Run> = None;
        for n in 0..len {
            let (a, b) = (here.bytes(i + n), there.bytes(j + n));
            match &mut run {
                Some(run) if run.there + (a.start - run.start) == b.start => run.end = a.end,
                _ => self.0.extend(run.replace(Run { start: a.start, end: a.end, there: b.start })),
            }
        }
        self.0.extend(run);
    }

    /// The same for the text with `len` bytes more at the byte `at`.
    pub fn with_more(&self, at: u32, len: u32) -> Self {
        let parts = |run: &Run| {
            let cut = at.clamp(run.start, run.end);
            [Run { start: run.start, end: cut, there: run.there }, Run { start: cut + len, end: run.end + len, there: run.there + (cut - run.start) }]
        };
        let is_before = |run: &Run| run.end <= at;
        let moved = |run: &Run| if is_before(run) { vec![Run { ..*run }] } else { parts(run).into_iter().filter(|run| run.start < run.end).collect() };
        Self(self.0.iter().flat_map(moved).collect())
    }

    /// The place in the other text of the bytes `start..end`, a token or a part of one.
    pub fn of(&self, start: u32, end: u32) -> Option<(u32, u32)> {
        let run = self.0.get(self.0.partition_point(|run| run.end < end))?;
        (run.start <= start).then(|| (run.there + (start - run.start), run.there + (end - run.start)))
    }

    /// The place here of the bytes `start..end` of the other text, a token or a part of one.
    pub fn here(&self, start: u32, end: u32) -> Option<(u32, u32)> {
        let run = self.0.iter().find(|run| run.there <= start && end <= run.there + (run.end - run.start))?;
        Some((run.start + (start - run.there), run.start + (end - run.there)))
    }

    pub fn extend(&mut self, more: Option<Self>) {
        self.0.extend(more.into_iter().flat_map(|more| more.0));
    }

    /// Puts what [`Self::extend`] added into the order of the text.
    pub fn sort(&mut self) {
        self.0.sort_unstable_by_key(|run| run.start);
    }

    /// The bytes that the runs have in the other text, in its order.
    pub fn others(&self) -> Vec<(u32, u32)> {
        let mut others: Vec<(u32, u32)> = self.0.iter().map(|run| (run.there, run.there + (run.end - run.start))).collect();
        others.sort_unstable();
        others
    }
}

/// A text, or a node of it, without spaces and comments.
pub(super) struct Tokens<'t, 's> {
    tree: &'t SyntaxTree<'s>,
    /// The numbers in the tree of the tokens that are left.
    numbers: Vec<u32>,
    /// The bodies of functions, without those inside of others.
    bodies: Vec<NodeId>,
}

impl<'t, 's> Tokens<'t, 's> {
    pub fn of_node(tree: &'t SyntaxTree<'s>, node: NodeId) -> Self {
        let (first, end) = if node == tree.root() { (0, tree.tokens.len() as u32) } else { (tree.node(node).first, tree.node(node).end) };
        let numbers = (first..end).filter(|&n| !tree.tokens[n as usize].is_trivia()).collect();
        let functions = (node.0..tree.node(node).subtree_end).map(NodeId).filter(|&n| tree.kind(n) == K::Fn);
        let mut end = 0;
        let outermost = |&body: &NodeId| {
            let is_outermost = tree.node(body).first >= end;
            end = end.max(tree.node(body).end);
            is_outermost
        };
        let bodies = functions.filter_map(|function| tree.child(function, K::BlockExpr)).filter(outermost).collect();
        Self { tree, numbers, bodies }
    }

    /// Which of the tokens are in the body number `n`. The one after the last body is empty, at the end.
    fn body(&self, n: usize) -> Range<usize> {
        self.bodies.get(n).map_or(self.numbers.len()..self.numbers.len(), |&body| self.in_node(body))
    }

    /// The tokens outside the bodies.
    fn outside(&self) -> impl Iterator<Item = usize> + '_ {
        (0..=self.bodies.len()).flat_map(|n| if n == 0 { 0..self.body(0).start } else { self.body(n - 1).end..self.body(n).start })
    }

    /// A number for the text outside the bodies of functions.
    pub fn key(&self) -> u64 {
        self.outside().fold(self.bodies.len() as u64, |key, n| (key.rotate_left(5) ^ super::v5_ty_tables::fnv1a_str(self.text(n))).wrapping_mul(0x517c_c1b7_2722_0a95))
    }

    /// The names outside the bodies, without `r#`.
    pub fn names(&self) -> impl Iterator<Item = &'s str> + '_ {
        let is_name = |&n: &usize| matches!(self.tree.tokens[self.numbers[n] as usize].kind, TokenKind::Ident | TokenKind::RawIdent);
        self.outside().filter(is_name).map(|n| norm_ident(self.text(n)))
    }

    fn in_node(&self, node: NodeId) -> Range<usize> {
        let node = self.tree.node(node);
        self.numbers.partition_point(|&n| n < node.first)..self.numbers.partition_point(|&n| n < node.end)
    }

    fn bytes(&self, token: usize) -> Range<u32> {
        let token = &self.tree.tokens[self.numbers[token] as usize];
        token.start..token.end
    }

    fn text(&self, token: usize) -> &'s str {
        self.tree.tokens[self.numbers[token] as usize].text(self.tree.src)
    }

    /// How many of the tokens `mine` are the same as `theirs` of `other`, up to the first that is not.
    fn equal(&self, mine: impl Iterator<Item = usize>, other: &Tokens<'_, '_>, theirs: impl Iterator<Item = usize>) -> usize {
        mine.zip(theirs).take_while(|&(i, j)| self.text(i) == other.text(j)).count()
    }

    /// Whether an item inside the body number `n` has some of the tokens `edited`, or tokens on both sides of them.
    fn has_item_around(&self, n: usize, edited: &Range<usize>) -> bool {
        let Some(&body) = self.bodies.get(n) else { return false };
        self.tree.descendants(body).filter(|&node| self.tree.kind(node).is_item()).any(|node| {
            let item = self.in_node(node);
            item.start < edited.end && edited.start < item.end
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ridx_syntax::parse;

    /// Each place of `needle` in `text`, with the text at the place it has in `other`, or `-` without one.
    fn found(text: &str, other: &str, needle: &str) -> String {
        let places = Places::between(&parse(text), &parse(other)).expect("the same items");
        let there =
            |at: usize| places.of(at as u32, (at + needle.len()) as u32).map_or("-".to_string(), |(start, end)| format!("{start} {}", &other[start as usize..end as usize]));
        text.match_indices(needle).map(|(at, _)| there(at)).collect::<Vec<_>>().join(", ")
    }

    #[test]
    fn items_keep_their_places_over_edits_in_bodies() {
        let disk = "struct A;\nfn one() {\n    let a = 1;\n}\nimpl A {\n    fn two(&self) -> u8 { 2 }\n}\nfn six() {}\n";
        let two = disk.find("two").unwrap();
        let six = disk.find("six").unwrap();
        // In the text itself, after more of a body, with a line and a comment between items, and with a body cut to nothing.
        for text in [
            disk.to_string(),
            disk.replace("let a = 1;", "let a = 1;\n    let b = (a, \"}\");"),
            disk.replace("impl", "\n// More.\nimpl").replace("&self", " & self"),
            disk.replace("let a = 1;", ""),
        ] {
            assert_eq!(found(&text, disk, "two"), format!("{two} two"), "{text}");
            assert_eq!(found(&text, disk, "six"), format!("{six} six"), "{text}");
        }
        // Code moved from one body to another leaves the function between them where it is.
        let moved = disk.replace("let a = 1;", "").replace("six() {}", "six() { let a = 1; }");
        assert_eq!(found(&moved, disk, "two"), format!("{two} two"));
    }

    #[test]
    fn what_is_written_in_a_text_moves_what_comes_behind_it() {
        let text = "struct A;\nfn one() { 1 }\nfn two() {}\n";
        for at in [0, text.find("one").unwrap(), text.find("fn two").unwrap(), text.len()] {
            let more = " mod more {} ";
            let places = Places::same(text.len()).with_more(at as u32, more.len() as u32);
            let written = [&text[..at], more, &text[at..]].concat();
            for name in ["A", "one", "two"] {
                let (here, there) = (written.find(name).unwrap() as u32, text.find(name).unwrap() as u32);
                assert_eq!(places.of(here, here + name.len() as u32), Some((there, there + name.len() as u32)), "{name} {at}");
            }
            assert_eq!(places.of(written.find("more").unwrap() as u32, written.find("more").unwrap() as u32 + 4), None);
        }
    }

    #[test]
    fn texts_with_other_items_have_nothing_in_common() {
        let disk = "fn one() { 1 }\nfn two() {}\n";
        for text in [
            "fn one() { 1 }\nfn three() {}\n",
            "fn one() { 1 }\n",
            "fn one() -> u8 { 1 }\nfn two() {}\n",
            "fn one();\nfn two() {}\n",
            "const A: u8 = 1;\nfn one() { 1 }\nfn two() {}\n",
        ] {
            assert!(Places::between(&parse(text), &parse(disk)).is_none(), "{text}");
        }
        // The same tokens around the bodies, but these are elsewhere.
        assert!(Places::between(&parse("fn one() fn two() {}"), &parse("fn one() {} fn two()")).is_none());
    }

    #[test]
    fn an_item_in_a_body_has_its_place_until_one_is_edited() {
        let disk = "fn f() {\n    struct In { a: u8 }\n    let x = In { a: 1 };\n    fn own() -> u8 { 2 }\n}\n";
        let (item, own) = (disk.find("In").unwrap(), disk.find("own").unwrap());
        let edited = |old: &str, new: &str| disk.replace(old, new);
        let statement = edited("let x", "let y = 5;\n    let xx");
        assert!(found(&statement, disk, "In").starts_with(&format!("{item} In, ")), "{}", found(&statement, disk, "In"));
        assert_eq!(found(&statement, disk, "own"), format!("{own} own"));
        // A field more, another name of the same length, and an edit in the function: these are other items now, and the ones
        // beside them may use them.
        for text in [edited("a: u8", "a: u8, b: u8"), edited("struct In", "struct On"), edited("{ 2 }", "{ 3 }"), edited("a: u8 }", "}")] {
            assert_eq!(found(&text, disk, "own"), "-", "{text}");
            assert!(found(&text, disk, "In").split(", ").all(|place| place == "-"), "{text}");
        }
        // An item taken out leaves the others as they are.
        assert_eq!(found(&edited("struct In { a: u8 }", ""), disk, "own"), format!("{own} own"));
    }
}
