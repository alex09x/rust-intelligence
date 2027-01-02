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

use super::alternatives::now;
use super::places::{place, place_at, position, range, span, Place, Span};
use super::typed::{place_of, Same, Texts, Uses};
use super::uses::{text_of, uri_of};
use super::with_text_crates::{add_text, There};
use super::{byte_at, byte_of_place, edited, of_index, Asked, Files, Handler, IndexView, Items, World};
use crate::live::LiveLocation;
use crate::lsp::closed_files::is_of_library;
use crate::lsp::error::LspResult;
use crate::lsp::hierarchy::value_use::{is_value, Arguments};
use crate::lsp::hierarchy::written::{Function, Written};
use crate::lsp::navigation::handle_references;
use crate::lsp::position_converter::{Moved, OnDisk, PositionConverter};
use crate::lsp::protocol::{lsp_symbol_kind, path_to_uri, uri_to_path};
use ridx_format::{raw_names, DefKind, ResolvedDefinition};
use ridx_syntax::{SyntaxKind as K, SyntaxTree, TokenKind as T};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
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

/// The names that the function whose name is at the byte `at` of `text` calls something by.
pub(super) fn called_in(text: &str, at: usize) -> Vec<String> {
    let (tree, args) = (ridx_syntax::parse(text), Arguments::default());
    let Some(function) = args.written.at(&tree, at) else { return Vec::new() };
    let called = names_called(&tree, &function, &args).into_iter().map(|name| raw_names::of_token(&text[name]).to_string());
    called.collect::<BTreeSet<_>>().into_iter().collect()
}

/// Where `function` has these names, in the calls of macros too.
fn names_called(tree: &SyntaxTree<'_>, function: &Function, args: &Arguments) -> Vec<Range<usize>> {
    let first = tree.tokens.partition_point(|token| (token.start as usize) < function.all.start);
    let names = tree.tokens[first..].iter().take_while(|token| (token.start as usize) < function.all.end);
    let names = names.filter(|token| matches!(token.kind, T::Ident | T::RawIdent)).map(|token| token.range());
    let is_own = |at: usize| args.written.around(tree, at).as_ref() == Some(function);
    names.filter(|name| (is_called(tree, name.start) || is_value(tree, name.start, args)) && is_own(name.start)).collect()
}

/// `function` of the text of `tree` as an item of a hierarchy.
fn written_item(tree: &SyntaxTree<'_>, uri: &str, function: &Function) -> Value {
    let place = |bytes: &Range<usize>| range(place_at(tree.src, bytes.start), place_at(tree.src, bytes.end));
    let kind = if function.is_member { DefKind::AssocFn } else { DefKind::Fn };
    json!({ "name": &tree.src[function.name.clone()], "kind": lsp_symbol_kind(kind), "uri": uri, "range": place(&function.all), "selectionRange": place(&function.name) })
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
    /// The item of a call hierarchy that `msg` asks about, as `handler` answers. A name in a file that the index does not have can be of one that it has.
    pub(in crate::lsp) fn item(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        match self.asked_by_text(msg, &mut world).filter(|there| !there.is_asked(msg)) {
            Some(There::Indexed(question)) => return self.item(&question, world, handler),
            Some(There::New(place)) => {
                let files = edited(world.mr, world.ov);
                let ws = world.mr.find_workspace_for_path(&place.file);
                return Ok(Vec::from_iter(ws.and_then(|ws| new_item(&place, &Texts { ws, now: world.ov, files: &files }))).into());
            }
            None => {}
        }
        let Items { value, files, is_new } = self.items_and_files(msg, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler);
        let (asked, mut known) = (Asked::of(msg), value?);
        // From a call the index reports a method. Leave the document symbol alone at its own declaration.
        for item in known.as_array_mut().into_iter().flatten().filter(|item| item["kind"] == 12) {
            if item["uri"] == asked.uri && span(&item["selectionRange"]).is_some_and(|(a, b)| asked.at.is_some_and(|p| a <= p && p < b)) {
                continue;
            }
            let Some(file) = item["uri"].as_str().and_then(|uri| files.get(&uri_to_path(uri))) else { continue };
            let Some(start) = place(&item["selectionRange"]["start"]) else { continue };
            let byte = byte_at(&file.now, start);
            let tree = ridx_syntax::parse(&file.now);
            if Written::default().at(&tree, byte).is_some_and(|f| f.name.start == byte && f.is_member) {
                item["kind"] = json!(lsp_symbol_kind(DefKind::AssocFn));
            }
        }
        let ws = world.mr.find_workspace_for_path(Path::new(&asked.file)).filter(|_| is_new && known.as_array().is_some_and(Vec::is_empty));
        let Some((ws, at)) = ws.zip(asked.at) else { return Ok(known) };
        let (text, texts) = (text_of(&asked, &mut world), Texts { ws, now: world.ov, files: &files });
        let item = match raw_names::token_at(&text, byte_at(&text, at)).and_then(|name| texts.named_at(&asked.file, &text, name.start)) {
            Some(Ok(def)) if matches!(def.kind, DefKind::Fn | DefKind::AssocFn) => item_of(&def, &texts, (&mut of_index(&files), world.conv)),
            Some(Err(place)) => new_item(&place, &texts),
            _ => None,
        };
        Ok(Vec::from_iter(item).into())
    }

    /// The answer of `handler` to who calls the item of `msg`, or what it calls (`is_incoming` or not), with the calls in new text.
    pub(in crate::lsp) fn calls(&mut self, msg: &Value, mut world: World<'_>, is_incoming: bool, handler: &Handler<'_>) -> LspResult<Value> {
        let Items { value, mut files, mut is_new } = self.items_and_files(msg, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler);
        let mut calls = value?.as_array().cloned().unwrap_or_default();
        // Those on lines that were changed are looked for in new text.
        calls.retain(|call| call["fromRanges"].as_array().is_some_and(|ranges| !ranges.is_empty()));
        let asked = Asked::of(msg);
        let at = place(&msg["params"]["item"]["selectionRange"]["start"]).or_else(|| place(&msg["params"]["item"]["range"]["start"]));
        if let Some(at) = at.filter(|_| is_incoming) {
            self.add_callers((&asked, at, is_new), &mut world, &mut calls, msg["params"]["item"]["name"].as_str().unwrap_or_default())?;
            return Ok(calls.into());
        }
        let ws = world.mr.find_workspace_for_path(Path::new(&asked.file));
        if let Some((of, at)) = ws.and_then(|ws| self.text_crates(ws, &world)).zip(at) {
            add_text(&of, &asked.file, &mut files, |_| true);
            is_new |= files.get(&asked.file).is_some_and(|moved| moved.by_text.is_some() && moved.is_new(at.0));
        }
        if let Some((at, moved)) = at.zip(files.get(&asked.file)) {
            outgoing(&asked, (at, is_new), moved, &files, &mut world, &mut calls);
        }
        Ok(calls.into())
    }

    /// Adds the calls that the index does not have: those in new text, and in code that a `#[cfg(…)]` leaves out.
    fn add_callers(&mut self, (asked, at, is_new): (&Asked, Place, bool), world: &mut World<'_>, calls: &mut Vec<Value>, name: &str) -> LspResult<()> {
        let params = json!({ "textDocument": { "uri": asked.uri }, "position": position(at), "context": { "includeDeclaration": false } });
        let (question, there) = (json!({ "method": "textDocument/references", "params": params }), World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv });
        let uses = self.all_uses_and_by_text(&question, there, &|msg, mr, ov, conv| Ok(handle_references(msg, mr.doc_ws(msg), ov, conv)))?;
        let (mut by_file, files): (BTreeMap<String, Vec<Span>>, _) = (BTreeMap::new(), edited(world.mr, world.ov));
        // The selection of a generated method can spell the trait rather than the method.
        if let Some(ws) = world.mr.find_workspace_for_path(Path::new(&asked.file)).filter(|_| !files.is_empty()) {
            let texts = Texts { ws, now: world.ov, files: &files };
            if let Some(def) = texts.generated_at(&asked.file, at, name) {
                let target = texts.target_of(Ok(def));
                let finder = Uses { texts, name, target: &target };
                let mut conv = of_index(&files);
                for (file, changed) in files.iter().filter(|(_, m)| m.has_new(name)) {
                    let found = finder.in_new_text(file, changed, &mut conv);
                    by_file.entry(file.clone()).or_default().extend(found.into_iter().filter_map(|(at, same)| (same == Same::Yes).then_some(at)));
                }
            }
        }
        for one in uses.as_array().into_iter().flatten() {
            let file = uri_to_path(one["uri"].as_str().unwrap_or_default());
            by_file.entry(file).or_default().extend(span(&one["range"]));
        }
        if let Some(of) = world.mr.find_workspace_for_path(Path::new(&asked.file)).and_then(|ws| self.text_crates(ws, world)) {
            without_others(calls, &by_file, |file| of.moved(file, files.get(file).map(|moved| &**moved)));
        }
        for (file, places) in by_file {
            let Some(ws) = world.mr.find_workspace_for_path(Path::new(&file)) else { continue };
            let (text, known_in, moved) = (now(&file, world), ws.resolved_reader_file_ids(&file), files.get(&file));
            let is_of_library = if known_in.is_empty() { is_of_library(ws, &file) } else { known_in.iter().all(|&(unit, _)| ws.is_reader_external(unit)) };
            let (uri, texts) = (uri_of(&file, world.ov), Texts { ws, now: world.ov, files: &files });
            // Of code that is known by its text alone the index has no calls.
            let by_text = self.text_crates(ws, world).and_then(|of| of.moved(&file, moved.map(|moved| &**moved)));
            let mut tree = None;
            let args = Arguments::default();
            for (start, end) in places {
                let bytes = byte_at(&text, start)..byte_at(&text, end);
                let col = text[super::line_start(&text, start.0)..bytes.start].chars().count() as u32 + 1;
                let before = moved.map_or(Some(start.0), |moved| moved.line_before(start.0).filter(|_| !moved.is_unindexed));
                let is_known = before.is_some_and(|line| ws.is_known_at(&known_in, (line + 1, col), raw_names::of_token(&text[bytes.clone()])));
                // Of a line that it had the index knows the calls, but those of a new function and those that a library makes.
                let is_told = !is_new
                    && !by_text.as_ref().is_some_and(|text| text.is_read_anew(start.0))
                    && !is_of_library
                    && (is_known || before.is_some() && !texts.is_off(&file, &text, bytes.start));
                if is_told {
                    continue;
                }
                let tree = tree.get_or_insert_with(|| ridx_syntax::parse(&text));
                if !(is_called(tree, bytes.start) || is_value(tree, bytes.start, &args)) {
                    continue;
                }
                if let Some(caller) = args.written.around(tree, bytes.start) {
                    add(calls, "from", written_item(tree, &uri, &caller), range(start, end));
                }
            }
        }
        Ok(())
    }
}

/// Takes the calls out of `calls` that are not among the uses `places`, on lines that the text of now tells of by `by_text`: the index has what they were.
fn without_others(calls: &mut Vec<Value>, places: &BTreeMap<String, Vec<Span>>, by_text: impl Fn(&str) -> Option<Moved>) {
    let mut texts = BTreeMap::new();
    for call in calls.iter_mut() {
        let file = uri_to_path(call["from"]["uri"].as_str().unwrap_or_default());
        let Some(moved) = texts.entry(file.clone()).or_insert_with(|| by_text(&file)) else { continue };
        let is_use = |at: &Span| places.get(&file).is_some_and(|places| places.contains(at));
        let is_kept = |range: &Value| span(range).is_none_or(|at| !moved.is_read_anew(at.0 .0) || is_use(&at));
        call["fromRanges"].as_array_mut().into_iter().for_each(|ranges| ranges.retain(is_kept));
    }
    calls.retain(|call| call["fromRanges"].as_array().is_some_and(|ranges| !ranges.is_empty()));
}

/// Adds the calls of the function at `at` on the lines that the text tells of, and for one that the index does not have those on all lines.
fn outgoing(asked: &Asked, (at, is_all): (Place, bool), moved: &Moved, files: &Files, world: &mut World<'_>, calls: &mut Vec<Value>) {
    let Some(ws) = world.mr.find_workspace_for_path(Path::new(&asked.file)) else { return };
    let (tree, texts) = (ridx_syntax::parse(&moved.now), Texts { ws, now: world.ov, files });
    let args = Arguments::default();
    let Some(caller) = args.written.at(&tree, byte_at(&moved.now, at)) else { return };
    let mut conv = of_index(files);
    let is_new = |name: &Range<usize>| is_all || moved.is_read_anew(place_at(&moved.now, name.start).0);
    let unknown = texts.in_unknown_calls(&asked.file, &tree);
    let is_known = |name: &Range<usize>| !unknown.iter().any(|call| call.contains(&name.start));
    for name in names_called(&tree, &caller, &args).into_iter().filter(is_new).filter(is_known) {
        // Of a path the last name is what is called.
        let rest = moved.now[name.end..].trim_start();
        if rest.starts_with("::") && !rest.starts_with("::<") {
            continue;
        }
        let item = match texts.target_at(&asked.file, &moved.now, name.start).or_else(|| texts.named_through(&asked.file, &moved.now, name.start)) {
            Some(Ok(def))
                if matches!(def.kind, DefKind::Fn | DefKind::AssocFn) || (matches!(def.kind, DefKind::Variant | DefKind::VariantCtor) && is_called(&tree, name.start)) =>
            {
                item_of(&def, &texts, (&mut conv, world.conv))
            }
            Some(Err(place)) => new_item(&place, &texts),
            _ => None,
        };
        let place = range(place_at(&moved.now, name.start), place_at(&moved.now, name.end));
        let is_there = |call: &Value| call["fromRanges"].as_array().is_some_and(|ranges| ranges.contains(&place));
        if moved.by_text.is_some() {
            // The index has what the name was.
            let is_other = |item: &Value, call: &Value| call["to"]["uri"] != item["uri"] || call["to"]["selectionRange"]["start"] != item["selectionRange"]["start"];
            calls.retain(|call| !is_there(call) || !item.as_ref().is_some_and(|item| is_other(item, call)));
        }
        let is_known = calls.iter().any(is_there);
        if let Some(item) = item.filter(|_| !is_known) {
            add(calls, "to", item, place);
        }
    }
}

/// `def` as an item of a hierarchy, where it is now. `disk`: tells whether its file changed there.
pub(super) fn item_of(def: &ResolvedDefinition<'_>, texts: &Texts<'_>, (conv, disk): (&mut PositionConverter, &mut PositionConverter)) -> Option<Value> {
    let (file, start) = place_of(def, conv);
    let end = (def.end_line.saturating_sub(1), conv.char_col_to_utf16_col(&file, def.end_line, def.end_col));
    let now = |moved: &Moved| moved.kept((start, end)).or_else(|| texts.declared_now(def)).or_else(|| moved.found((start, end)));
    let on_disk = if texts.now.get(&file).is_none() { disk.on_disk(texts.ws, &file) } else { OnDisk::Indexed };
    let (start, end) = match (texts.files.get(&file), &on_disk) {
        (Some(moved), _) | (None, OnDisk::Moved(moved)) => now(moved)?,
        _ => (start, end),
    };
    let place = range(start, end);
    Some(json!({ "name": def.name, "kind": lsp_symbol_kind(def.kind), "detail": def.signature, "uri": path_to_uri(&file), "range": place, "selectionRange": place }))
}

/// The function that new text declares at `place`.
fn new_item(place: &LiveLocation, texts: &Texts<'_>) -> Option<Value> {
    let file = place.file.to_str()?;
    let text = texts.text_now(file)?;
    let at = byte_of_place(&text, place);
    let tree = ridx_syntax::parse(&text);
    let function = Written::default().at(&tree, at).filter(|function| function.name.start == at)?;
    Some(written_item(&tree, &path_to_uri(file), &function))
}
