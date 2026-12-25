/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a name stands for while some open buffer has text the index did not compile: by name resolution over the
//! buffers as they are now, not by the spelling of the name.

use super::{byte_offset_from_conv_or_overlay, live_db_for, place};
use crate::live::LiveLocation;
use crate::lsp::closed_files::is_of_library;
use crate::lsp::protocol::PositionConverter;
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::raw_names::token_at;
use ridx_format::{DefKind, ResolvedDefinition, WorkspaceIndex};
use serde_json::Value;

/// What a name stands for: at least one of the two is known.
pub(crate) struct UnsavedName<'a> {
    /// The definition the index has of it.
    pub def: Option<ResolvedDefinition<'a>>,
    /// Where a changed buffer declares it.
    pub place: Option<LiveLocation>,
}

impl<'a> UnsavedName<'a> {
    /// The name at the 1-based `line` and character column `col` of `file`. `None` while every open buffer is what the
    /// index compiled.
    pub(crate) fn at(ws: &'a WorkspaceIndex, overlays: &OverlayManager, conv: &mut PositionConverter, file: &str, line: u32, col: u32) -> Option<Self> {
        // Of a library the index has the items, and not what the names in its code are.
        if !overlays.open_file_paths().iter().any(|f| overlays.get(f).is_some_and(|o| o.is_dirty())) && !is_of_library(ws, file) {
            return None;
        }
        let offset = byte_offset_from_conv_or_overlay(file, line, col, overlays, conv)?;
        let open = overlays.get(file);
        let name = open.map(|open| token_at(&open.text, offset as usize)).unwrap_or_default();
        let is_use = open.zip(name.as_ref()).is_none_or(|(open, name)| open.can_be_use(name));
        if !is_use && open.is_some_and(|open| open.is_opaque(offset as usize)) {
            return None;
        }
        let is_in_string = |open: &DocumentOverlay, name| open.macro_args().at(name).is_some_and(|argument| argument.literal.is_some());
        // A name in a string is asked about in the text that has it in place of the string.
        let text = match open.filter(|open| open.is_opaque(offset as usize)) {
            Some(open) => Some(name.as_ref().filter(|name| is_in_string(open, name)).map(|_| open.macro_args().without_strings(&open.text))?),
            None => None,
        };
        let offset = if text.is_some() { name?.start as u32 } else { offset };
        let live = live_db_for(ws);
        let mut live = live.lock().unwrap_or_else(|e| e.into_inner());
        // Where a name is declared it stands for that, whatever has the same name in the modules around it.
        let declared = if text.is_none() { live.declaration_at(ws, file, offset, Some(overlays)) } else { None };
        let target = match declared {
            Some(declared) => declared,
            None => live.name_targets_in(ws, file, text.as_deref(), (&[offset], false), Some(overlays))?.pop()??,
        };
        let def = target.indexed.and_then(|(reader, number)| ws.definition_by_number(reader, number));
        // `vec![Config { size: 1 }]`: what is no use there can be the name of a field.
        let is_field = || def.as_ref().is_some_and(|def| def.kind == DefKind::Field);
        (is_use || is_field()).then_some(())?;
        (def.is_some() || target.place.is_some()).then_some(Self { def, place: target.place })
    }

    /// The field or method whose name starts at the byte `name` of `file`, by the type of what is before the dot.
    pub(crate) fn of_member(ws: &'a WorkspaceIndex, overlays: &OverlayManager, file: &str, name: usize) -> Option<Self> {
        let target = live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).member_target(ws, file, name, Some(overlays))?;
        Some(Self { def: target.indexed.and_then(|(reader, number)| ws.definition_by_number(reader, number)), place: target.place })
    }

    /// Where it is defined, as a location of the protocol.
    pub(super) fn location(&self, ws: &WorkspaceIndex, overlays: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
        if let Some(v) = self.place.as_ref().and_then(|p| place::of_live(ws, p, overlays, conv)) {
            return Some(v);
        }
        let def = self.def.as_ref()?;
        place::of_definition(ws, def, overlays, conv).or_else(|| place::on_edited_line(ws, def, overlays, conv))
    }
}
