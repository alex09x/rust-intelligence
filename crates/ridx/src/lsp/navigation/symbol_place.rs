/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where a macro or a member that the syntax of a file names is (see [`super::syntactic`]), found in the index.

use super::syntactic::{byte_offset, position, shorthand};
use super::{place, type_definition_parse};
use crate::lsp::protocol::{uri_to_path, PositionConverter};
use crate::overlay::OverlayManager;
use ridx_format::workspace::WorkspaceSymbol;
use ridx_format::{item_path, DefKind, WorkspaceIndex};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The file a name is asked in, with its text as it is now.
pub(super) struct Asked<'a> {
    pub(super) file: &'a str,
    pub(super) text: &'a str,
    pub(super) overlays: &'a OverlayManager,
    pub(super) ws: &'a WorkspaceIndex,
}

impl Asked<'_> {
    /// The 1-based line and character column the index knows byte `offset` of the text by: mapped onto the compiled text
    /// when the buffer was edited since (review of 2bca7861: a line added above an `impl` shifted it).
    fn index_position(&self, offset: usize) -> Option<(u32, u32)> {
        let line = position(self.text, offset).0 + 1;
        let col = self.text[..offset].rsplit('\n').next().map_or(0, |s| s.chars().count()) as u32 + 1;
        match self.overlays.get(self.file).filter(|o| o.is_dirty()) {
            Some(o) => o.map_live_to_compiled(line, col),
            None => Some((line, col)),
        }
    }

    fn of_symbol(&self, s: &WorkspaceSymbol<'_>, conv: &mut PositionConverter) -> Option<Value> {
        let (file, span) = (symbol_file(s), s.span);
        let (start, end) = ((span.start_line(), span.start_col()), (span.end_line(), span.end_col()));
        place::of_name(self.ws, file.to_str()?, s.name, start, end, self.overlays, conv)
    }

    /// The `macro_rules!` that a call of `name` means, one not defined in this file above it. `sites` are the bytes of the
    /// call and of the `use`s of the name, `qualifier` is the path before it.
    pub(super) fn macro_place(&self, name: &str, sites: impl Iterator<Item = usize>, qualifier: Option<&str>, conv: &mut PositionConverter) -> Option<Value> {
        // The macro the index resolves the call to (the driver records a call of a non-std bang macro, and a qualified
        // path resolves through the index), then the one a `use` of the file imports.
        for site in sites {
            let resolved = self.index_position(site).and_then(|(l, c)| self.ws.find_definition_at(self.file, l, c));
            let found = resolved.filter(|d| d.kind == DefKind::Macro && d.name == name).and_then(|d| place::of_definition(self.ws, &d, self.overlays, conv));
            if found.is_some() {
                return found;
            }
        }
        // Else a `macro_rules!` of that name the index holds: of the crate the call's path names, else the workspace's own
        // before a dependency's.
        let mut syms: Vec<_> = self.ws.search_symbols(name).into_iter().filter(|s| s.kind == DefKind::Macro && s.name == name).collect();
        let own = |s: &WorkspaceSymbol| self.ws.workspace_root().is_some_and(|r| symbol_file(s).starts_with(r));
        match qualifier.map(|q| q.trim_start_matches("::").split("::").next().unwrap_or("")) {
            Some("crate" | "self" | "super" | "$crate") => syms.retain(own),
            Some(krate) => syms.retain(|s| s.crate_name.replace('-', "_") == krate.trim_start_matches("r#")),
            None => syms.sort_by_key(|s| macro_rank(own(s), s.crate_name)),
        }
        self.of_symbol(syms.first()?, conv)
    }

    /// `member` of what the name at byte `anchor` of the file resolves to in the index: a field of a struct or variant, an
    /// item of a trait.
    pub(super) fn member_place(&self, anchor: usize, member: &str, kinds: &[DefKind], conv: &mut PositionConverter) -> Option<Value> {
        let (line, col) = self.index_position(anchor)?;
        let path = format!("{}::{member}", self.ws.full_path(&self.ws.find_definition_at(self.file, line, col)?));
        let is_it = |s: &WorkspaceSymbol| s.name == member && kinds.contains(&s.kind) && item_path::full(s.path, s.crate_name) == path;
        self.of_symbol(&self.ws.search_symbols(member).into_iter().find(is_it)?, conv)
    }
}

/// `found`, the definition answer at the request's position, with the field when the name there is a shorthand field
/// (`Foo { x }` names both the field and the binding, and rust-analyzer gives both; the binding came alone).
pub(super) fn with_shorthand_field(found: Value, msg: &Value, ws: Option<&WorkspaceIndex>, overlays: &OverlayManager, conv: &mut PositionConverter) -> Value {
    let file = uri_to_path(msg["params"]["textDocument"]["uri"].as_str().unwrap_or(""));
    let at = &msg["params"]["position"];
    let (line, character) = (at["line"].as_u64().unwrap_or(0) as u32, at["character"].as_u64().unwrap_or(0) as u32);
    let field = ws.and_then(|ws| {
        let text = overlays.get(&file).map(|o| o.text.clone()).or_else(|| std::fs::read_to_string(&file).ok())?;
        let (anchor, name) = shorthand(&text, byte_offset(&text, line, character)?)?;
        Asked { file: &file, text: &text, overlays, ws }.member_place(anchor, &name, &[DefKind::Field], conv)
    });
    match field {
        Some(f) if f != found && !found.is_null() => json!([f, found]),
        Some(f) => f,
        None => found,
    }
}

/// The order of the macros of a name an unqualified call may mean, with no `use` of it: the workspace's own, then the
/// standard library's (its macros are in every crate's prelude), then a dependency's. `println!` went to `anstream`'s, a
/// dependency's macro of the same name the code never imports.
pub(super) fn macro_rank(own: bool, crate_name: &str) -> u8 {
    match (own, crate_name) {
        (true, _) => 0,
        (_, "std" | "core" | "alloc") => 1,
        _ => 2,
    }
}

/// The file on disk of a symbol the index holds. A symbol of the standard library is recorded relative to the
/// sysroot's sources (`library/core/src/macros/mod.rs`), which a symbol search joins to the workspace's root: `include!`
/// went to `library/core/…` in the workspace, no file.
pub(super) fn symbol_file(s: &WorkspaceSymbol) -> PathBuf {
    let relative = Path::new(s.file);
    let path = if relative.is_relative() && relative.starts_with("library/") { relative.to_path_buf() } else { s.resolved_path() };
    type_definition_parse::on_disk(path)
}
