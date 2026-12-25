/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The calls of a call hierarchy that are in new text. The index knows those in the indexed texts.

use super::closed::add_changed;
use super::places::{place, place_at, range, span, Place};
use super::target::Target;
use super::typed::{place_of, Same, Texts, Told, Uses};
use super::uses::declared_at;
use super::{byte_at, byte_of_place, in_index, of_index, Asked, Files, Handler, IndexView, Items, World};
use crate::live::LiveLocation;
use crate::lsp::error::LspResult;
use crate::lsp::position_converter::Moved;
use crate::lsp::protocol::{lsp_symbol_kind, path_to_uri};
use ridx_format::{DefKind, ResolvedDefinition};
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;

/// Whether the name at byte `at` is what a call calls.
fn is_called(tree: &SyntaxTree<'_>, at: usize) -> bool {
    let node = tree.covering(at);
    let mut above = std::iter::once(node).chain(tree.ancestors(node));
    match above.find(|&n| !matches!(tree.kind(n), K::Name | K::PathSegment | K::Path | K::PathExpr)) {
        Some(call) if tree.kind(call) == K::CallExpr => tree.children(call).next().is_some_and(|called| tree.range(called).contains(&at)),
        Some(call) if tree.kind(call) == K::MethodCallExpr => tree.child(call, K::Name).is_some_and(|name| tree.range(name).contains(&at)),
        Some(call) if tree.kind(call) == K::TokenTree => {
            let rest = tree.src[at..].trim_start_matches(|c: char| c.is_alphanumeric() || c == '_' || c == '#');
            rest.trim_start().starts_with('(')
        }
        _ => false,
    }
}

/// Whether the name at byte `at` is that of a function taken as a value: `map(name)`.
fn is_value(tree: &SyntaxTree<'_>, at: usize) -> bool {
    let node = tree.covering(at);
    let above = std::iter::once(node).chain(tree.ancestors(node)).find(|&n| !matches!(tree.kind(n), K::Name | K::PathSegment | K::Path));
    above.is_some_and(|n| tree.kind(n) == K::PathExpr)
}

/// The function that byte `at` of `text` is in, as an item of a hierarchy.
fn function_around(tree: &SyntaxTree<'_>, uri: &str, at: usize) -> Option<Value> {
    let node = tree.ancestors(tree.covering(at)).find(|&n| tree.kind(n) == K::Fn)?;
    let name = tree.range(tree.child(node, K::Name)?);
    let is_member = tree.ancestors(node).nth(1).is_some_and(|n| matches!(tree.kind(n), K::Impl | K::Trait));
    let place = |bytes: std::ops::Range<usize>| range(place_at(tree.src, bytes.start), place_at(tree.src, bytes.end));
    let kind = if is_member { DefKind::AssocFn } else { DefKind::Fn };
    Some(json!({ "name": &tree.src[name.clone()], "kind": lsp_symbol_kind(kind), "uri": uri, "range": place(tree.range(node)), "selectionRange": place(name) }))
}

/// Adds a call to `calls`, where `end` (`from` or `to`) names the item at its other end.
fn add(calls: &mut Vec<Value>, end: &str, item: Value, range: Value) {
    let is_it = |call: &Value| call[end]["uri"] == item["uri"] && call[end]["selectionRange"]["start"] == item["selectionRange"]["start"];
    // What a function calls is listed for each call.
    match calls.iter_mut().find(|call| end == "from" && is_it(call)) {
        Some(call) => {
            let ranges = call["fromRanges"].as_array_mut().into_iter().filter(|ranges| !ranges.contains(&range));
            ranges.for_each(|ranges| {
                ranges.push(range.clone());
                ranges.sort_by_key(|range| place(&range["start"]));
            });
        }
        None => calls.push(json!({ end: item, "fromRanges": [range] })),
    }
}

impl IndexView {
    /// The answer of `handler` to who calls the item of `msg`, or what it calls (`is_incoming` or not), with the calls in new text.
    pub(in crate::lsp) fn calls(&mut self, msg: &Value, mut world: World<'_>, is_incoming: bool, handler: &Handler<'_>) -> LspResult<Value> {
        let Items { value, mut files, is_new } = self.items_and_files(msg, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler);
        let mut calls = value?.as_array().cloned().unwrap_or_default();
        // Those on lines that were changed are looked for in new text.
        calls.retain(|call| call["fromRanges"].as_array().is_some_and(|ranges| !ranges.is_empty()));
        let asked = Asked::of(msg);
        let sources = world.mr.find_workspace_for_path(Path::new(&asked.file)).filter(|_| is_incoming).map(|ws| (ws, self.sources.of(ws)));
        if let Some((ws, sources)) = &sources {
            add_changed(&mut files, (ws, sources), msg["params"]["item"]["name"].as_str().unwrap_or_default(), &mut world);
        }
        let at = place(&msg["params"]["item"]["selectionRange"]["start"]).or_else(|| place(&msg["params"]["item"]["range"]["start"]));
        if let (Some(at), false) = (at, files.is_empty()) {
            if let Some((_, sources)) = &sources {
                incoming(msg, (&asked, at), &files, sources, &mut world, &mut calls);
            } else if let Some(moved) = files.get(&asked.file) {
                outgoing(&asked, (at, is_new), moved, &files, &world, &mut calls);
            }
        }
        Ok(calls.into())
    }
}

fn incoming(msg: &Value, (asked, at): (&Asked, Place), files: &Files, sources: &[(String, u64)], world: &mut World<'_>, calls: &mut Vec<Value>) {
    let Some(ws) = world.mr.find_workspace_for_path(Path::new(&asked.file)) else { return };
    let (mut conv, texts) = (of_index(files), Texts { ws, now: world.ov, files });
    let question = if files.contains_key(&asked.file) { in_index(msg, asked, files, world) } else { Some(msg.clone()) };
    let before = question.and_then(|question| Some((Asked::of(&question).file, place(&question["params"]["item"]["selectionRange"]["start"])?)));
    let def = before.and_then(|(file, at)| ws.find_definition_at(&file, at.0 + 1, conv.utf16_col_to_char_col(&file, at.0 + 1, at.1)));
    let target = match (def, files.get(&asked.file)) {
        (Some(def), _) => Target::Indexed(def, HashSet::new(), None),
        (None, Some(moved)) => Target::New(texts.new_at(declared_at(&asked.file, &moved.now, byte_at(&moved.now, at)))),
        _ => return,
    };
    let name = msg["params"]["item"]["name"].as_str().unwrap_or_default();
    let uses = Uses { texts, name, target: &target };
    let in_new = files.iter().filter(|(file, _)| uses.can_be_in(file)).map(|(file, moved)| (file.clone(), moved.now.clone(), uses.in_new_text(file, moved, &mut conv)));
    let mut found: Vec<(String, String, Told)> = in_new.collect();
    if matches!(target, Target::New(..)) {
        found.extend(uses.in_indexed_text(sources, world.ov, &mut conv).into_iter().map(|(file, moved, found)| (file, moved.now, found)));
    }
    for (file, text, mut used) in found {
        used.retain(|(_, same)| *same == Same::Yes);
        if used.is_empty() {
            continue;
        }
        let (tree, uri) = (ridx_syntax::parse(&text), world.ov.get(&file).map_or_else(|| path_to_uri(&file), |open| open.uri.clone()));
        for ((start, end), _) in used {
            let at = byte_at(&text, start);
            if let Some(caller) = (is_called(&tree, at) || is_value(&tree, at)).then(|| function_around(&tree, &uri, at)).flatten() {
                add(calls, "from", caller, range(start, end));
            }
        }
    }
}

/// Adds the calls on new lines of the function at `at`, and for one that the index does not have those on all lines.
fn outgoing(asked: &Asked, (at, is_all): (Place, bool), moved: &Moved, files: &Files, world: &World<'_>, calls: &mut Vec<Value>) {
    let Some(ws) = world.mr.find_workspace_for_path(Path::new(&asked.file)) else { return };
    let (tree, texts) = (ridx_syntax::parse(&moved.now), Texts { ws, now: world.ov, files });
    let node = tree.covering(byte_at(&moved.now, at));
    let Some(caller) = std::iter::once(node).chain(tree.ancestors(node)).find(|&n| tree.kind(n) == K::Fn) else { return };
    let mut conv = of_index(files);
    let is_new = |node: NodeId| is_all || moved.line_before(place_at(&moved.now, tree.range(node).start).0).is_none();
    let names = tree.descendants(caller).filter(|&n| matches!(tree.kind(n), K::Name | K::PathSegment) && is_new(n));
    for name in names.map(|n| tree.range(n)).filter(|name| is_called(&tree, name.start)) {
        let Some(name) = ridx_format::raw_names::token_at(&moved.now, name.start) else { continue };
        // Of a path the last name is what is called.
        if moved.now[name.end..].trim_start().starts_with("::") {
            continue;
        }
        let item = match texts.target_at(&asked.file, &moved.now, name.start) {
            Some(Ok(def)) if matches!(def.kind, DefKind::Fn | DefKind::AssocFn | DefKind::Variant | DefKind::VariantCtor) => item_of(&def, &texts, &mut conv),
            Some(Err(place)) => new_item(&place, files),
            _ => None,
        };
        if let Some(item) = item {
            add(calls, "to", item, range(place_at(&moved.now, name.start), place_at(&moved.now, name.end)));
        }
    }
}

fn item_of(def: &ResolvedDefinition<'_>, texts: &Texts<'_>, conv: &mut crate::lsp::position_converter::PositionConverter) -> Option<Value> {
    let (file, start) = place_of(def, conv);
    let end = (def.end_line.saturating_sub(1), conv.char_col_to_utf16_col(&file, def.end_line, def.end_col));
    let now = |moved: &Moved| moved.kept((start, end)).or_else(|| texts.declared_now(def)).or_else(|| moved.found((start, end)));
    let (start, end) = texts.files.get(&file).map_or(Some((start, end)), |moved| now(moved))?;
    let place = range(start, end);
    Some(json!({ "name": def.name, "kind": lsp_symbol_kind(def.kind), "detail": def.signature, "uri": path_to_uri(&file), "range": place, "selectionRange": place }))
}

/// The function that new text declares at `place`.
fn new_item(place: &LiveLocation, files: &Files) -> Option<Value> {
    let file = place.file.to_str()?;
    let text = &files.get(file)?.now;
    let at = byte_of_place(text, place);
    function_around(&ridx_syntax::parse(text), &path_to_uri(file), at).filter(|item| span(&item["selectionRange"]).is_some_and(|(start, _)| start == place_at(text, at)))
}
