/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Names in code that a `#[cfg(…)]` leaves out. The index has none of them, and for the rest of the crate that code is not there. So it is
//! asked about in the text that the file would have where the condition holds.

use super::byte_at;
use super::places::Place;
use super::typed::{Same, Texts, Told, Uses};
use crate::lsp::navigation::live_db_for;
use crate::lsp::position_converter::{Moved, PositionConverter};
use ridx_format::WorkspaceIndex;
use ridx_syntax::{use_leaves, NodeId, SyntaxKind as K, SyntaxTree, TokenKind};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;

/// What is between the brackets of a `#[cfg(…)]`, without spaces and comments.
type Condition = String;

/// Another text of a file, which the names are looked up in until this is dropped.
struct StandIn<'a> {
    ws: &'a WorkspaceIndex,
    file: &'a str,
}

impl<'a> StandIn<'a> {
    fn new(ws: &'a WorkspaceIndex, file: &'a str, text: &str) -> Self {
        live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).set_file_overlay(file, text);
        Self { ws, file }
    }
}

impl Drop for StandIn<'_> {
    fn drop(&mut self) {
        live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).clear_file_overlay(self.file);
    }
}

impl Texts<'_> {
    /// Whether a `#[cfg(…)]` leaves out the code at the byte `at` of `file`.
    fn is_left_out(&self, file: &str, at: usize) -> bool {
        live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).is_left_out_at(self.ws, file, at as u32, Some(self.now))
    }

    /// What `ask` answers about the byte `at` of `text`, the file `file`, as if the code there was compiled. `None` where it is.
    pub fn if_compiled<R>(&self, (file, text, at): (&str, &str, usize), ask: impl FnOnce() -> Option<R>) -> Option<R> {
        if !text.contains("cfg") || !self.is_left_out(file, at) {
            return None;
        }
        let tree = ridx_syntax::parse(text);
        let _text = StandIn::new(self.ws, file, &with_conditions(&tree, &conditions_around(&tree, at))?);
        ask()
    }
}

impl Uses<'_> {
    /// Tells the names of `told`, those of the file `file` that has the text `moved`, that nothing told so far and that are in code which a
    /// `#[cfg(…)]` leaves out. What is not told there either stays, as in the text of the index.
    pub fn tell_left_out(&self, (file, moved): (&str, &Moved), told: &mut Told, conv: &mut PositionConverter) {
        if !moved.now.contains("cfg") || told.iter().all(|(_, same)| *same != Same::Unknown) {
            return;
        }
        let tree = ridx_syntax::parse(&moved.now);
        let mut left_out: BTreeMap<BTreeSet<Condition>, HashSet<(Place, Place)>> = BTreeMap::new();
        for (span, same) in told.iter_mut().filter(|(_, same)| *same == Same::Unknown) {
            let at = byte_at(&moved.now, span.0);
            if self.texts.is_left_out(file, at) {
                *same = Same::No;
                left_out.entry(conditions_around(&tree, at)).or_default().insert(*span);
            }
        }
        for (conditions, spans) in left_out {
            let Some(text) = with_conditions(&tree, &conditions) else { continue };
            let _text = StandIn::new(self.texts.ws, file, &text);
            let lines: HashSet<u32> = spans.iter().map(|(start, _)| start.0).collect();
            let known = self.told(file, &Moved::new(moved.indexed.clone(), text), |line, _| lines.contains(&line), conv);
            for (span, same) in known.into_iter().filter(|(span, same)| spans.contains(span) && *same != Same::Unknown) {
                told.iter_mut().filter(|(known, _)| *known == span).for_each(|(_, known)| *known = same);
            }
        }
    }
}

/// The condition of `attribute`, if it is a `#[cfg(…)]`.
fn condition(tree: &SyntaxTree<'_>, attribute: NodeId) -> Option<Condition> {
    let words: Vec<&str> = tree.tokens_of(attribute).iter().filter(|token| !token.is_trivia()).map(|token| token.text(tree.src)).collect();
    let start = words.iter().position(|word| *word == "cfg").filter(|&at| at <= 3 && words.get(at + 1) == Some(&"("))?;
    let end = words.iter().rposition(|word| *word == ")").filter(|&end| end > start + 1)?;
    Some(words[start + 2..end].concat())
}

/// The parts of `list` with the conditions that each has. The attributes of an item are in it, and those of a statement are in front.
fn parts(tree: &SyntaxTree<'_>, list: NodeId) -> Vec<(NodeId, Vec<Condition>)> {
    let (mut parts, mut before) = (Vec::new(), Vec::new());
    for part in tree.children(list) {
        if tree.kind(part) == K::Attr {
            before.extend(condition(tree, part));
            continue;
        }
        let own = tree.children(part).take_while(|&own| tree.kind(own) == K::Attr).filter_map(|own| condition(tree, own));
        parts.push((part, std::mem::take(&mut before).into_iter().chain(own).collect()));
    }
    parts
}

/// The conditions of all code around the byte `at`.
fn conditions_around(tree: &SyntaxTree<'_>, at: usize) -> BTreeSet<Condition> {
    let node = tree.covering(at);
    let around = std::iter::once(node).chain(tree.ancestors(node));
    around.flat_map(|node| parts(tree, node)).filter(|(part, _)| tree.range(*part).contains(&at)).flat_map(|(_, conditions)| conditions).collect()
}

/// The names that `item` gives to the code around it: `*` for all of a module, and `impl Shape::area` for what it adds to a type.
fn names(tree: &SyntaxTree<'_>, item: NodeId) -> Vec<String> {
    let written = |name: Range<usize>| ridx_format::raw_names::of_token(&tree.src[name]).to_string();
    match tree.kind(item) {
        K::Use => {
            let name = |leaf: ridx_syntax::UseLeaf| if leaf.is_glob { Some("*".to_string()) } else { leaf.alias.or_else(|| leaf.path.last().cloned()).map(written) };
            use_leaves(tree, item).into_iter().filter_map(name).collect()
        }
        K::Impl => {
            let words = tree.tokens_of(item).iter().filter(|token| !token.is_trivia());
            let words = words.skip_while(|token| token.text(tree.src) != "impl").take_while(|token| token.kind != TokenKind::LBrace);
            let of = words.map(|token| token.text(tree.src)).collect::<Vec<_>>().join(" ");
            let own = tree.child(item, K::ItemList).into_iter().flat_map(|list| tree.children(list)).flat_map(|own| names(tree, own));
            own.map(|name| format!("{of}::{name}")).collect()
        }
        K::LetStmt => {
            let bindings = tree.descendants(item).filter(|&node| tree.kind(node) == K::IdentPat);
            bindings.filter_map(|node| tree.child(node, K::Name)).map(|name| written(tree.range(name))).collect()
        }
        _ => tree.child(item, K::Name).map(|name| written(tree.range(name))).into_iter().collect(),
    }
}

/// The text of `tree` as if `conditions` held: without the attributes that have them, and without the items that another condition gives in
/// place of those behind them. Two that give one name cannot be there at once. All that stays is at the same bytes.
fn with_conditions(tree: &SyntaxTree<'_>, conditions: &BTreeSet<Condition>) -> Option<String> {
    let nodes = || tree.descendants(tree.root());
    let attributes = nodes().filter(|&node| tree.kind(node) == K::Attr && condition(tree, node).is_some_and(|condition| conditions.contains(&condition)));
    let mut without: Vec<Range<usize>> = attributes.map(|attribute| tree.range(attribute)).collect();
    for list in nodes().filter(|&node| matches!(tree.kind(node), K::SourceFile | K::ItemList | K::BlockExpr)) {
        let (mut here, mut others) = (HashSet::new(), Vec::new());
        for (part, own) in parts(tree, list).into_iter().filter(|(_, own)| !own.is_empty()) {
            if own.iter().any(|condition| conditions.contains(condition)) {
                here.extend(names(tree, part));
            } else {
                others.push(part);
            }
        }
        without.extend(others.into_iter().filter(|&other| names(tree, other).iter().any(|name| here.contains(name))).map(|other| tree.range(other)));
    }
    let mut text = tree.src.as_bytes().to_vec();
    for range in without {
        let part = text.get_mut(range)?;
        // The columns of a line count characters.
        if !part.is_ascii() {
            return None;
        }
        part.iter_mut().filter(|byte| !byte.is_ascii_whitespace()).for_each(|byte| *byte = b' ');
    }
    String::from_utf8(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_where_the_conditions_hold() {
        let text = "#[cfg(windows)]
use a::Config;
#[cfg(unix)]
use b::{Config, Other};
#[cfg(unix)]
use c::Third;
#[cfg( windows )]
mod inner {
    #[cfg(feature = \"extra\")]
    fn run() {
        #[cfg(debug)]
        let one = 1;
        #[cfg(not(debug))]
        let one = 2;
        #[cfg(debug)]
        stop(one);
    }
}
fn stays() {}
";
        let tree = ridx_syntax::parse(text);
        let conditions = conditions_around(&tree, text.find("stop").unwrap());
        assert_eq!(conditions.iter().map(String::as_str).collect::<Vec<_>>(), ["debug", "feature=\"extra\"", "windows"]);
        let now = with_conditions(&tree, &conditions).unwrap();
        assert_eq!(now.len(), text.len());
        let lines: Vec<&str> = now.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        let expected = ["use a::Config;", "#[cfg(unix)]", "use c::Third;", "mod inner {", "fn run() {", "let one = 1;", "stop(one);", "}", "}", "fn stays() {}"];
        assert_eq!(lines, expected);
        assert!(conditions_around(&tree, text.find("stays").unwrap()).is_empty());
        for (code, name) in [
            ("impl<T> Of<T> { fn a() {} }", "impl < T > Of < T >::a"),
            ("use a::{b as c};", "c"),
            ("use a::*;", "*"),
            ("fn r#made() {}", "made"),
            ("macro_rules! m { () => {} }", "m"),
        ] {
            let tree = ridx_syntax::parse(code);
            assert_eq!(names(&tree, tree.children(tree.root()).next().unwrap()), [name], "{code}");
        }
    }
}
