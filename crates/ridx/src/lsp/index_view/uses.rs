/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The uses of a name: references, highlights and rename. The index knows those in the indexed texts, new text is searched for more.

use super::closed::add_changed;
use super::found::Found;
use super::given::{given, item_before, rename_new, Given};
use super::givers::other_names;
use super::in_macros::{about_declared, place_to_ask, with_names_in_macros};
use super::macro_bodies::{in_body, InBody};
use super::places::{byte_of, nowhere, range, Place, Walk};
use super::target::{Item, Target};
use super::typed::{is_item, Texts, Uses};
use super::uses_now::now;
use super::without_index::own_name;
use super::{about, byte_at, edited, in_index, kept, of_index, Asked, Files, Handler, IndexView, World};
use crate::lsp::closed_files::is_of_library;
use crate::lsp::editing::ident::is_valid_rust_ident;
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::navigation::handle_references;
use crate::lsp::navigation::variable::places_in_text;
use crate::lsp::position_converter::Moved;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
use ridx_syntax::SyntaxKind;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;

impl IndexView {
    /// The answer of `handler` to a question about the uses of a name.
    pub(in crate::lsp) fn uses(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        let (asked, mut files) = (Asked::of(msg), edited(world.mr, world.ov));
        let method = msg["method"].as_str().unwrap_or_default();
        let (Some(at), Some(ws)) = (asked.at, world.mr.find_workspace_for_path(Path::new(&asked.file))) else { return handler(msg, world.mr, world.ov, world.conv) };
        let is_of_library = is_of_library(ws, &asked.file);
        if is_of_library && method == "textDocument/rename" {
            return Err(of_library(&asked, at, &mut world));
        }
        if let Some(open) = world.ov.get(&asked.file) {
            // All uses of a local variable are in the text, and so are those of a type parameter, but for the ones in macros.
            let (line, col) = (at.0 + 1, open.utf16_col_to_char_col(at.0 + 1, at.1));
            let places = places_in_text(Some(ws), open, line, col);
            if !places.all.is_empty() {
                let text = open.text.clone();
                let declared = places.declared.map(|(line, col)| (line - 1, open.char_col_to_utf16_col(line, col)));
                let known = handler(msg, world.mr, world.ov, world.conv)?;
                return match declared {
                    Some(declared) => with_names_in_macros(msg, (&asked, &text, declared), known, &files, &mut world, ws),
                    None => Ok(known),
                };
            }
        }
        if let Some(declared) = about_declared(msg, &asked, &files, &world, ws) {
            return self.uses(&declared, world, handler);
        }
        let text = text_of(&asked, &mut world);
        let Some(place) = raw_names::token_at(&text, byte_at(&text, at)) else { return handler(msg, world.mr, world.ov, world.conv) };
        let name = raw_names::of_token(&text[place.clone()]);
        if is_of_library && method == "textDocument/documentHighlight" {
            return in_library(msg, (&asked, at, &text), (ws, &files), world, handler);
        }
        if method != "textDocument/documentHighlight" {
            let changed = self.sources.changed(ws, world.conv);
            if let Some(unknown) = add_changed(&mut files, &changed, name, &mut world).filter(|_| method == "textDocument/rename") {
                return Err(LspError::request_failed(format!("Cannot rename `{name}`: {unknown} has another text than the one that was indexed, which is not known")));
            }
        }
        let in_macro = in_body(ws, (&asked.file, files.get(&asked.file).map(|moved| &**moved)), &text, place.start);
        let is_rename = method == "textDocument/rename";
        let given = if is_rename { given(msg, &asked, &files, &world)? } else { None };
        let texts = Texts { ws, now: world.ov, files: &files };
        let named_now = || if is_rename { texts.renamed_at(&asked.file, &text, place.start) } else { texts.named_at(&asked.file, &text, place.start) };
        // A line that has the text which was indexed can name what is new, whatever it named then.
        let is_about_new = || files.values().any(|moved| moved.has_new(name)) && matches!(named_now(), Some(Err(place)) if texts.is_new(&place));
        // The index has no names of code that is left out. One that a `use … as` gives is told by the text.
        let is_given = |item: &Item<'_>| item.as_ref().is_ok_and(|def| is_rename && name != "Self" && !raw_names::is_token_of(name, own_name(def)));
        let is_left_out = in_macro.is_none() && texts.is_unknown_and_left_out(&asked, (at, &text, place.start));
        let left_out = if is_left_out { named_now().filter(|item| !is_given(item)) } else { None };
        if left_out.is_some() {
            self.left_out.files(ws, &mut self.sources, name);
        }
        let question = match (files.get(&asked.file), given) {
            _ if in_macro.is_some() => match in_macro {
                Some(InBody::Known(place)) => Some(about(msg, &asked.uri, place)),
                _ => named_there(msg, (&asked, &text, place.start), &files, &world, ws),
            },
            (_, Some(Given::New)) => return rename_new(msg, &asked, (at, &text), &files, world, handler),
            (_, Some(Given::Indexed(question))) => Some(question),
            _ if left_out.is_some() => left_out.and_then(Result::ok).map(|def| {
                let (file, place) = self.left_out.place_to_ask(&texts, &def, &mut of_index(&files));
                about(msg, &uri_of(&file, world.ov), place)
            }),
            _ if is_about_new() => None,
            (None, _) if files.is_empty() || is_known_at(ws, &asked.file, &text, place.start) => Some(msg.clone()),
            (None, _) => None,
            _ => in_index(msg, &asked, &files, &world),
        };
        // Of a file without an index the handler reads the text alone, and an item in it can have uses in other files.
        let is_unindexed = files.get(&asked.file).is_some_and(|moved| moved.is_unindexed);
        let is_new = in_macro.is_none() && (is_unindexed || (is_rename && question.is_none()));
        let named = if is_new { named_now() } else { None };
        let question = match named {
            Some(Ok(def)) => Some(about_def(msg, &def, &files, &world, ws)),
            Some(Err(_)) => None,
            None if is_rename && is_new && is_unindexed && !texts.is_root_of_target(&asked.file) => {
                return Err(LspError::request_failed(format!("Cannot rename `{name}`: it is not known what it stands for, and the file is not indexed yet")));
            }
            None => question,
        };
        let Some(question) = question else { return self.uses_of_new(msg, &asked, (at, &text), files, world, handler) };
        let is_elsewhere = Asked::of(&question).file != asked.file;
        let answer = if is_elsewhere && method == "textDocument/documentHighlight" {
            // Highlights of an item that is declared in another file are its references in this one.
            let mut answer = self.ask(&question, files, &mut world, &|msg, mr, ov, conv| Ok(handle_references(msg, mr.doc_ws(msg), ov, conv)));
            if let Ok(Value::Array(found)) = &mut answer.value {
                found.retain(|location| location["uri"].as_str().is_some_and(|uri| uri_to_path(uri) == asked.file));
                found.iter_mut().for_each(|location| *location = json!({ "range": location["range"], "kind": 1 }));
            }
            answer
        } else {
            self.ask(&question, files, &mut world, handler)
        };
        let is_kept = answer.files.is_empty();
        if is_kept && (answer.value.is_err() || self.in_macros.files(ws, name, world.conv).is_empty()) {
            return answer.value;
        }
        if is_unindexed && is_nothing(&answer.value) {
            return self.uses_of_new(msg, &asked, (at, &text), answer.files, world, handler);
        }
        now(msg, (&asked, at, &text), &question, ws, answer, &world, &mut self.in_macros)
    }

    /// The uses of an item that new text declares. The index has none.
    fn uses_of_new(&mut self, msg: &Value, asked: &Asked, (at, text): (Place, &str), files: Files, world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        let known = handler(msg, world.mr, world.ov, world.conv);
        let method = msg["method"].as_str().unwrap_or_default();
        let Some(ws) = world.mr.find_workspace_for_path(Path::new(&asked.file)) else { return known };
        let byte = byte_at(text, at);
        let Some(name) = raw_names::token_at(text, byte).map(|name| raw_names::of_token(&text[name])).filter(|name| !is_keyword(name)) else { return known };
        let texts = Texts { ws, now: world.ov, files: &files };
        let found = if method == "textDocument/rename" { texts.renamed_at(&asked.file, text, byte) } else { texts.named_at(&asked.file, text, byte) };
        let Some(Err(place)) = found else { return known };
        let own_name = texts.name_of(&Err(place.clone()));
        let new = texts.new_at(place);
        // No code that is compiled uses what is declared in code that is left out.
        let is_seen = is_item(new.kind) && !texts.is_of_left_out(&new.place);
        let mut found = Found::new(msg, if method == "textDocument/rename" { json!({ "changes": {} }) } else { json!([]) });
        if found.is_rename() && !is_valid_rust_ident(found.new_name) {
            // The handler says so.
            return known;
        }
        if let Some(why) = new.refusal.filter(|_| found.is_rename()) {
            return Err(LspError::request_failed(format!("Cannot rename `{name}`: {why}")));
        }
        let (kind, target) = (new.kind, Target::New(new));
        let uses = Uses { texts, name, target: &target };
        let mut others = BTreeSet::new();
        if !found.is_rename() {
            others = other_names(texts, &target, |file| found.is_about(file, asked), world.conv);
            others.extend(own_name);
            others.remove(name);
            others.extend(has_self(kind).then(|| "Self".to_string()));
        }
        for (file, moved) in files.iter().filter(|(file, _)| found.is_about(file, asked) && uses.can_be_in(file)).collect::<Vec<_>>() {
            let mut names = uses.in_new_text(file, moved, world.conv);
            for name in &others {
                let other = Uses { name, ..uses };
                names.extend(other.in_new_text(file, moved, world.conv));
                if is_seen && !moved.is_unindexed && name != "Self" {
                    names.extend(other.in_indexed_lines(file, moved, world.conv));
                }
            }
            // A name behind `as` is a place to rename, and no use.
            names.retain(|((start, _), _)| found.is_rename() || item_before(&moved.now, *start).is_none());
            if is_seen && !moved.is_unindexed {
                names.extend(uses.in_indexed_lines(file, moved, world.conv));
            }
            found.add((file, &uri_of(file, world.ov), moved), kind, name, names)?;
        }
        if is_seen && method != "textDocument/documentHighlight" {
            // `pub use item as name` can give another file the name.
            for name in others.iter().map(String::as_str).filter(|name| *name != "Self").chain([name]) {
                for (file, moved, names) in (Uses { name, ..uses }).in_indexed_text(&self.sources.of(ws), world.ov, world.conv) {
                    found.add((&file, &uri_of(&file, world.ov), &moved), kind, name, names)?;
                }
            }
        }
        if found.value["changes"].as_object().is_some_and(|changes| changes.is_empty()) {
            return known;
        }
        Ok(found.value)
    }

    /// Whether the name asked about can be renamed, and which part of the text it is.
    pub(in crate::lsp) fn prepare_rename(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        let (asked, files) = (Asked::of(msg), edited(world.mr, world.ov));
        let is_of_library = world.mr.find_workspace_for_path(Path::new(&asked.file)).is_some_and(|ws| is_of_library(ws, &asked.file));
        if let Some(at) = asked.at.filter(|_| is_of_library) {
            return Err(of_library(&asked, at, &mut world));
        }
        let known = handler(msg, world.mr, world.ov, world.conv);
        if let Some(declared) = named_in_macro(msg, &asked, &files, &mut world).filter(|_| known.is_err()) {
            return Ok(declared);
        }
        let Some(at) = asked.at.filter(|_| known.is_err()) else { return known };
        let text = text_of(&asked, &mut world);
        let (line, byte) = (text.lines().nth(at.0 as usize).unwrap_or_default(), byte_at(&text, at));
        let Some(name) = raw_names::token_at(line, byte_of(line, at.1)) else { return known };
        let start = byte_at(&text, (at.0, 0)) + name.start;
        let ws = world.mr.find_workspace_for_path(Path::new(&asked.file));
        let is_left_out = ws.is_some_and(|ws| Texts { ws, now: world.ov, files: &files }.is_unknown_and_left_out(&asked, (at, &text, start)));
        let moved = files.get(&asked.file).filter(|moved| !moved.is_same() && !is_left_out).cloned();
        if let Some((question, moved)) = in_index(msg, &asked, &files, &world).zip(moved) {
            let answer = self.ask(&question, files, &mut world, handler).value?;
            if kept(&asked, at, &moved, world.ov).is_some() {
                let texts = |uri: &str| (uri_to_path(uri) == asked.file).then_some(&*moved);
                return Ok(Walk { uri: &asked.uri, moved: &texts, is_strict: true, declared: &nowhere }.walk(&answer).unwrap_or(answer));
            }
        } else {
            let Some(ws) = ws else { return known };
            let is_indexed = !files.contains_key(&asked.file) && is_known_at(ws, &asked.file, &text, start);
            let texts = Texts { ws, now: world.ov, files: &files };
            let is_new = || !files.is_empty() && (is_declared_at(&text, byte) || matches!(texts.target_at(&asked.file, &text, byte), Some(Err(_))));
            // In code that is left out also what the index has.
            let is_unread = is_left_out || files.get(&asked.file).is_some_and(|moved| moved.is_unindexed);
            let named = if is_unread { texts.named_at(&asked.file, &text, start) } else { None };
            if named.as_ref().is_some_and(|item| is_external(ws, item)) {
                return Err(external_symbol(raw_names::of_token(&line[name])));
            }
            let can_be = |item: Item<'_>| item.map_or_else(|place| texts.new_at(place).refusal.is_none(), |_| true);
            if is_keyword(&line[name.clone()]) || is_indexed || !(is_new() || named.is_some_and(can_be)) {
                return known;
            }
        }
        let character = |byte: usize| super::places::character_of(line, byte);
        Ok(json!({ "range": range((at.0, character(name.start)), (at.0, character(name.end))), "placeholder": raw_names::of_token(&line[name]) }))
    }
}

/// Why the name at `at` is not renamed: it is in the source of a library, in the cache of Cargo or the toolchain. It is not the user's to
/// edit, and the index does not know where else the library uses an item.
fn of_library(asked: &Asked, at: Place, world: &mut World<'_>) -> LspError {
    let text = text_of(asked, world);
    external_symbol(raw_names::token_at(&text, byte_at(&text, at)).map_or("", |name| raw_names::of_token(&text[name])))
}

pub(super) fn external_symbol(name: &str) -> LspError {
    LspError::request_failed(format!("Cannot rename external symbol '{name}'"))
}

/// Whether `item` is one of a library.
pub(super) fn is_external(ws: &WorkspaceIndex, item: &Item<'_>) -> bool {
    item.as_ref().is_ok_and(|def| def.reader_idx.is_some_and(|reader| ws.is_reader_external(reader)))
}

/// The highlights in the source of a library: what its text names there.
fn in_library(msg: &Value, (asked, at, text): (&Asked, Place, &str), (ws, files): (&WorkspaceIndex, &Files), world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
    let known = handler(msg, world.mr, world.ov, world.conv)?;
    let (texts, byte) = (Texts { ws, now: world.ov, files }, byte_at(text, at));
    let Some(name) = raw_names::token_at(text, byte).map(|name| raw_names::of_token(&text[name])) else { return Ok(known) };
    let Some(target) = texts.named_at(&asked.file, text, byte).map(|item| texts.target_of(item)) else { return Ok(known) };
    let all = Moved::new(String::new(), text.to_string());
    let names = Uses { texts, name, target: &target }.in_new_text(&asked.file, &all, world.conv);
    let mut found = Found::new(msg, known);
    found.add((&asked.file, &asked.uri, &all), DefKind::Local, name, names)?;
    Ok(found.value)
}

/// The answer to `prepareRename` at the name of a variable, a parameter or a lifetime in the body of a macro.
fn named_in_macro(msg: &Value, asked: &Asked, files: &Files, world: &mut World<'_>) -> Option<Value> {
    let ws = world.mr.find_workspace_for_path(Path::new(&asked.file))?;
    about_declared(msg, asked, files, world, ws)?;
    let (text, at) = (text_of(asked, world), asked.at?);
    let name = super::in_macros::token_at(&text, byte_at(&text, at))?;
    let line = byte_at(&text, (at.0, 0));
    let character = |byte: usize| super::places::character_of(&text[line..], byte - line);
    Some(json!({ "range": range((at.0, character(name.start)), (at.0, character(name.end))), "placeholder": raw_names::of_token(&text[name]) }))
}

/// The question `msg` about the item that the name at byte `at` of `text` stands for by the text.
fn named_there(msg: &Value, (asked, text, at): (&Asked, &str, usize), files: &Files, world: &World<'_>, ws: &WorkspaceIndex) -> Option<Value> {
    let item = Texts { ws, now: world.ov, files }.target_at(&asked.file, text, at)?.ok()?;
    Some(about_def(msg, &item, files, world, ws))
}

/// The question `msg` about `def`.
fn about_def(msg: &Value, def: &ResolvedDefinition<'_>, files: &Files, world: &World<'_>, ws: &WorkspaceIndex) -> Value {
    let (file, place) = place_to_ask(ws, def, &mut of_index(files));
    about(msg, &uri_of(&file, world.ov), place)
}

/// Whether a handler found nothing at the place asked about.
pub(super) fn is_nothing(answer: &LspResult<Value>) -> bool {
    match answer {
        Ok(value) => value.as_array().is_none_or(Vec::is_empty) && value.get("changes").is_none(),
        Err(error) => error.message.starts_with("No renameable symbol"),
    }
}

/// `self`, `Self`, `super` and `crate` are read as names, too.
pub(super) fn is_keyword(token: &str) -> bool {
    raw_names::is_keyword_in(token, 2015)
}

/// The text that the file asked about has now.
pub(super) fn text_of(asked: &Asked, world: &mut World<'_>) -> String {
    world.ov.get(&asked.file).map(|open| open.text.clone()).or_else(|| world.conv.text_of(&asked.file)).unwrap_or_default()
}

/// Whether the index knows the name at `byte` of `text`, the one that `file` had when it was indexed.
fn is_known_at(ws: &WorkspaceIndex, file: &str, text: &str, byte: usize) -> bool {
    let line = text[..byte].matches('\n').count() as u32 + 1;
    let name = raw_names::token_at(text, byte).map_or("", |name| raw_names::of_token(&text[name]));
    ws.is_known_at(&ws.resolved_reader_file_ids(file), (line, col_of(text, byte)), name)
}

/// Whether `Self` can stand for an item of `kind`.
pub(super) fn has_self(kind: DefKind) -> bool {
    matches!(kind, DefKind::Struct | DefKind::Enum | DefKind::Union)
}

/// The column of `byte` of `text`, in characters from 1.
fn col_of(text: &str, byte: usize) -> u32 {
    text[text[..byte].rfind('\n').map_or(0, |end| end + 1)..byte].chars().count() as u32 + 1
}

/// What the name at `byte` declares, if it does.
fn declared_kind(text: &str, byte: usize) -> Option<SyntaxKind> {
    let tree = ridx_syntax::parse(text);
    let node = tree.covering(byte);
    tree.parent(node).filter(|_| tree.kind(node) == SyntaxKind::Name).map(|item| tree.kind(item))
}

pub(super) fn is_item_at(text: &str, byte: usize) -> bool {
    use SyntaxKind as K;
    matches!(declared_kind(text, byte), Some(K::Fn | K::Struct | K::Enum | K::Union | K::Trait | K::TypeAlias | K::Const | K::Static | K::MacroRules))
}

fn is_declared_at(text: &str, byte: usize) -> bool {
    is_item_at(text, byte) || matches!(declared_kind(text, byte), Some(SyntaxKind::TypeParam | SyntaxKind::ConstParam))
}

/// The document that the client has `file` as.
pub(super) fn uri_of(file: &str, ov: &OverlayManager) -> String {
    ov.get(file).map_or_else(|| path_to_uri(file), |open| open.uri.clone())
}
