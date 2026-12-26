/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Questions that are asked in the source of a library. The index has what is declared there and where the workspace uses it, and nothing of where the
//! code of the library does.

use super::closed::add_changed;
use super::found::Found;
use super::given::item_before;
use super::givers::names_given;
use super::places::place_at;
use super::target::Target;
use super::typed::{file_of, Texts, Uses};
use super::uses::{about_def, has_self};
use super::uses_now::now;
use super::without_index::own_name;
use super::{byte_at, line_start, Asked, Files, Handler, IndexView, Place, World};
use crate::lsp::closed_files::is_of_library;
use crate::lsp::error::LspResult;
use crate::lsp::position_converter::Moved;
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

impl<'a> Texts<'a> {
    /// The item that the source of a library declares by the name at byte `at` of `text`. The place tells it, where a name that is used there takes
    /// reading all of the crate.
    pub fn declared_in_library(&self, file: &str, text: &str, at: usize) -> Option<ResolvedDefinition<'a>> {
        let name = raw_names::token_at(text, at).filter(|_| is_of_library(self.ws, file))?;
        let (line, _) = place_at(text, name.start);
        let place = (line + 1, text[line_start(text, line)..name.start].chars().count() as u32 + 1);
        let declared = self.ws.find_definition_at(file, place.0, place.1).filter(|def| (def.start_line, def.start_col) == place && file_of(def) == file);
        declared.filter(|def| raw_names::is_token_of(raw_names::of_token(&text[name]), own_name(def)))
    }
}

impl IndexView {
    /// The uses of what a name in the source of a library stands for: the text of that tells which item it is and where else the file has it, and the index
    /// where the workspace uses it. `None` when it is no item of the index.
    pub(super) fn uses_of_library(
        &mut self,
        msg: &Value,
        (asked, at, text): (&Asked, Place, &str),
        files: &Files,
        world: &mut World<'_>,
        handler: &Handler<'_>,
    ) -> Option<LspResult<Value>> {
        let ws = world.mr.find_workspace_for_path(Path::new(&asked.file)).filter(|ws| is_of_library(ws, &asked.file))?;
        let name = raw_names::token_at(text, byte_at(text, at))?;
        let def = Texts { ws, now: world.ov, files }.named_at(&asked.file, text, name.start)?.ok()?;
        let question = about_def(msg, &def, files, world, ws);
        let mut with_changed = files.clone();
        let changed = self.sources.changed(ws, world.conv);
        add_changed(&mut with_changed, &changed, raw_names::of_token(&text[name]), world);
        let answer = self.ask(&question, with_changed, world, handler);
        let known = now(msg, (asked, at, text), &question, ws, answer, world, &mut self.in_macros);
        Some(known.and_then(|known| with_uses_in_file(msg, known, (asked, at, text), (ws, files), world)))
    }
}

/// The highlights in the source of a library.
pub(super) fn highlights(msg: &Value, asked: (&Asked, Place, &str), index: (&WorkspaceIndex, &Files), mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
    let known = handler(msg, world.mr, world.ov, world.conv)?;
    with_uses_in_file(msg, known, asked, index, &mut world)
}

/// `known` with the places in the source of a library, the file asked about, that its text tells to have the same item.
fn with_uses_in_file(msg: &Value, known: Value, (asked, at, text): (&Asked, Place, &str), (ws, files): (&WorkspaceIndex, &Files), world: &mut World<'_>) -> LspResult<Value> {
    let (texts, byte) = (Texts { ws, now: world.ov, files }, byte_at(text, at));
    let Some(name) = raw_names::token_at(text, byte).map(|name| raw_names::of_token(&text[name])) else { return Ok(known) };
    let Some(item) = texts.named_at(&asked.file, text, byte) else { return Ok(known) };
    let own_name = item.as_ref().map_or(name, |item| own_name(item)).to_string();
    let target = texts.target_of(item);
    let mut names: BTreeSet<String> = names_given(texts, &target, (&asked.file, text), world.conv).into_iter().collect();
    names.extend([name.to_string(), own_name]);
    let kind = match &target {
        Target::Indexed(def, ..) => def.kind,
        Target::New(new) => new.kind,
    };
    names.extend(has_self(kind).then(|| "Self".to_string()));
    let (all, mut found) = (Moved::new(String::new(), text.to_string()), Found::new(msg, known));
    for name in &names {
        let mut places = Uses { texts, name, target: &target }.in_new_text(&asked.file, &all, world.conv);
        // The name behind `as` is no use.
        places.retain(|((start, _), _)| item_before(text, *start).is_none());
        found.add((&asked.file, &asked.uri, &all), DefKind::Local, name, places)?;
    }
    Ok(found.value)
}
