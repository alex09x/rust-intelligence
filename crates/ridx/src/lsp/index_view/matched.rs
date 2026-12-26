/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Names that a macro matches as they are: `Color` in `(Color::$name:ident) => { Color::$name }`, and in the call `paint!(Color::Red)`. They stand for
//! nothing. A rename of the type that the body calls so changes them too, in the macro and in all of its calls.

use super::alternatives::{now, In};
use super::found::{documents_of, starts, Found};
use super::givers::place_in;
use super::places::character_of;
use super::uses::uri_of;
use super::uses_left_out::Left;
use super::{byte_at, edited, position, IndexView, World};
use crate::lsp::error::LspResult;
use crate::lsp::navigation::handle_references;
use crate::lsp::protocol::uri_to_path;
use ridx_format::raw_names;
use ridx_syntax::name_res::macro_arms;
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, Token, TokenKind as T};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

impl IndexView {
    /// `answer`, that to a rename, with the edits of such names in the macros whose bodies it changes.
    pub(super) fn with_matched(&mut self, msg: &Value, answer: Value, mut world: World<'_>) -> LspResult<Value> {
        let (mut places, mut macros) = (Vec::new(), Vec::new());
        for (uri, edits) in documents_of(&answer) {
            let (file, mut changed) = (uri_to_path(uri), HashSet::new());
            let text = now(&file, &mut world);
            if !text.contains("macro_rules") {
                continue;
            }
            starts(edits, uri, &mut changed);
            let changed: Vec<usize> = changed.into_iter().map(|(_, at)| byte_at(&text, at)).collect();
            let tree = ridx_syntax::parse(&text);
            for item in tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::MacroRules) {
                let Some(((name, matched), own)) = matched(&tree, item, &changed).zip(tree.child(item, K::Name)) else { continue };
                places.extend(matched.into_iter().map(|name| (file.clone(), place_in(&text, name.start))));
                macros.push((file.clone(), place_in(&text, tree.range(own).start), name.to_string()));
            }
        }
        for (file, at, name) in macros {
            let params = json!({ "textDocument": { "uri": uri_of(&file, world.ov) }, "position": position(at), "context": { "includeDeclaration": false } });
            let question = json!({ "method": "textDocument/references", "params": params });
            let there = World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv };
            let calls = self.all_uses(&question, there, &|msg, mr, ov, conv| Ok(handle_references(msg, mr.doc_ws(msg), ov, conv)), &mut Left::default())?;
            let mut all = HashSet::new();
            starts(&calls, "", &mut all);
            for (file, at) in all {
                let text = now(&file, &mut world);
                let names = in_call(&text, byte_at(&text, at), &name).into_iter().map(|name| (file.clone(), place_in(&text, name.start)));
                places.extend(names.filter(|name| !is_known(name, &text, &world)).collect::<Vec<_>>());
            }
        }
        let mut found = Found::new(msg, answer);
        for (file, start) in places {
            let text = now(&file, &mut world);
            let end = raw_names::token_at(&text, byte_at(&text, start)).map_or(start, |name| place_in(&text, name.end));
            found.add_edit(&file, &uri_of(&file, world.ov), json!({ "start": position(start), "end": position(end) }), found.new_name);
        }
        Ok(found.value)
    }
}

/// The name that some of the bytes `changed` start in the bodies of the macro `item`, and where the arms with these bodies want a call to have it as it is:
/// `Color` of `(Color::$name:ident)`. None when another arm does as well, for a call does not tell which of them it takes.
fn matched<'s>(tree: &SyntaxTree<'s>, item: NodeId, changed: &[usize]) -> Option<(&'s str, Vec<Range<usize>>)> {
    let is_in = |body: &[Token], at: usize| body.first().zip(body.last()).is_some_and(|(first, last)| (first.start as usize..last.end as usize).contains(&at));
    let arms = macro_arms(tree, item);
    let at = *changed.iter().find(|&&at| arms.iter().any(|(_, body)| is_in(body, at)))?;
    let name = raw_names::of_token(&tree.src[raw_names::token_at(tree.src, at)?]);
    let mut found = Vec::new();
    for (wanted, body) in arms {
        let names = as_they_are(tree.src, wanted, name);
        if !names.is_empty() && !changed.iter().any(|&at| is_in(body, at)) {
            return None;
        }
        found.extend(names);
    }
    (!found.is_empty()).then_some((name, found))
}

/// The names `name` in `wanted`, the pattern of an arm, but for those of its variables and of their kinds.
fn as_they_are(src: &str, wanted: &[Token], name: &str) -> Vec<Range<usize>> {
    let tokens: Vec<&Token> = wanted.iter().filter(|token| !token.is_trivia()).collect();
    let kind = |at: Option<usize>| at.and_then(|at| tokens.get(at)).map(|token| token.kind);
    // The kind of `$name:ident`.
    let is_fragment = |at: usize| kind(at.checked_sub(1)) == Some(T::Colon) && kind(at.checked_sub(3)) == Some(T::Dollar);
    let is_it = |at: usize| raw_names::of_token(tokens[at].text(src)) == name && kind(at.checked_sub(1)) != Some(T::Dollar) && !is_fragment(at);
    (0..tokens.len()).filter(|&at| is_it(at)).map(|at| tokens[at].start as usize..tokens[at].end as usize).collect()
}

/// The names `name` between the brackets of the call of a macro whose own name starts at the byte `at` of `text`.
fn in_call(text: &str, at: usize, name: &str) -> Vec<Range<usize>> {
    let tokens = ridx_syntax::lex(text).into_iter().filter(|token| !token.is_trivia() && token.start as usize >= at);
    let (mut found, mut depth) = (Vec::new(), 0);
    for (number, token) in tokens.enumerate().skip(1) {
        match token.kind {
            T::Bang if number == 1 => {}
            T::LParen | T::LBracket | T::LBrace => depth += 1,
            _ if depth == 0 => break,
            T::RParen | T::RBracket | T::RBrace => depth -= 1,
            _ if raw_names::of_token(token.text(text)) == name => found.push(token.start as usize..token.end as usize),
            _ => {}
        }
        if number > 1 && depth == 0 {
            break;
        }
    }
    found
}

/// Whether the index knows what stands at the place `at` of `file`, which has the text `text` now: that is changed with the rest, or something else.
fn is_known((file, at): &In, text: &str, world: &World<'_>) -> bool {
    let Some(ws) = world.mr.find_workspace_for_path(Path::new(file)) else { return false };
    let files = edited(world.mr, world.ov);
    let moved = files.get(file);
    let Some(before) = moved.map_or(Some(*at), |moved| Some(moved.name_before(*at)?.0)) else { return false };
    let line = moved.map_or(text, |moved| &moved.indexed).lines().nth(before.0 as usize).unwrap_or_default();
    let col = (0..=line.len()).filter(|&byte| line.is_char_boundary(byte)).position(|byte| character_of(line, byte) >= before.1).unwrap_or_default();
    let name = raw_names::token_at(text, byte_at(text, *at)).map_or("", |name| raw_names::of_token(&text[name]));
    ws.is_known_at(&ws.resolved_reader_file_ids(file), (before.0 + 1, col as u32 + 1), name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_are_matched_as_they_are() {
        let text = "macro_rules! Color {\n    ($name:ident Color::$Color:ident, $of:Color) => { Color::$Color };\n    (Red [Color]) => { Color::Red };\n    (other) => { 1 };\n}\nColor!(red Color::Red, Color); Color!{ Color }\nColor;\n\
                    macro_rules! make {\n    (make) => { Color };\n    (tag Color) => { 0 };\n}\n";
        let tree = ridx_syntax::parse(text);
        let macros: Vec<NodeId> = tree.children(tree.root()).filter(|&item| tree.kind(item) == K::MacroRules).collect();
        let lines = |names: Vec<Range<usize>>| -> Vec<(usize, usize)> {
            let place = |name: Range<usize>| (text[..name.start].matches('\n').count(), name.start - text[..name.start].rfind('\n').map_or(0, |end| end + 1));
            names.into_iter().map(place).collect()
        };
        let in_bodies: Vec<usize> = text.match_indices("=> { Color").map(|(at, _)| at + 5).collect();
        let found = |item: usize, changed: &[usize]| matched(&tree, macros[item], changed).map(|(name, places)| (name, lines(places)));
        assert_eq!(found(0, &in_bodies), Some(("Color", vec![(1, 17), (2, 10)])));
        // Not the name of the macro, not with an arm that wants the name and gives something else, and not where nothing wants it.
        assert_eq!((found(0, &[text.find("Color {").unwrap()]), found(1, &in_bodies), found(0, &in_bodies[..1])), (None, None, None));
        let call = |mark: &str| lines(in_call(text, text.find(mark).unwrap(), "Color"));
        assert_eq!([call("Color!(red"), call("Color!{"), call("Color;")], [vec![(5, 11), (5, 23)], vec![(5, 39)], vec![]]);
    }
}
