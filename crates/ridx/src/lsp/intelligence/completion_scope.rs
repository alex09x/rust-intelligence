/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in scope where a name is typed, each with the item it stands for there: one that the module or a block declares,
//! or that a `use` brings in, by whatever path and under the name the `use` gives it.

use super::completion_builtin::is_value_kind;
use super::completion_edits::{mark_decl, DECL_KEY};
use super::completion_macro::kind_of;
use crate::live::{LiveLocation, NameAt, ScopeName};
use crate::lsp::navigation::{live_db_for, type_definition_parse::on_disk};
use crate::overlay::OverlayManager;
use ridx_format::{is_type_or_module, item_path, DefKind, WorkspaceIndex, WorkspaceSymbol};
use ridx_syntax::sema_fn::norm_ident;
use serde_json::{json, Value};
use std::collections::HashSet;

/// How a list remembers the name of an item of `kind`, without `r#`: a type or a module, a function or a variable, and a macro can
/// have one name.
pub(super) fn seen_as(name: &str, kind: DefKind) -> String {
    match kind {
        DefKind::Macro => format!("{name}!"),
        DefKind::TyParam | DefKind::AssocTy => name.to_string(),
        kind if is_type_or_module(kind) => name.to_string(),
        _ => format!("{name}()"),
    }
}

/// The names in scope at a place that go with what is typed there.
pub(super) struct NamesInScope<'a> {
    names: Vec<(ScopeName, Option<WorkspaceSymbol<'a>>)>,
    /// The crate of the place.
    krate: Option<&'a str>,
}

impl<'a> NamesInScope<'a> {
    /// Those at the byte `at` of `file` for `typed`, which can stand anywhere in a name and in any case, as in a search of the
    /// index. None for a file that no unit of the index has.
    pub(super) fn at(ws: &'a WorkspaceIndex, file: &str, at: (usize, NameAt), overlays: &OverlayManager, typed: &str) -> Option<Self> {
        let typed = typed.to_ascii_lowercase();
        let is_wanted = |name: &str| name.to_ascii_lowercase().contains(&typed);
        let names = live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).names_in_scope(ws, file, (at.0 as u32, at.1), &is_wanted, Some(overlays))?;
        let with_symbol = |name: ScopeName| {
            let symbol = name.target.indexed.and_then(|(reader, def)| ws.symbol_at(reader, def));
            (name, symbol)
        };
        Some(Self { names: names.into_iter().map(with_symbol).collect(), krate: ws.crate_name_for_file(file) })
    }

    /// Whether something is called `name` there.
    pub(super) fn knows(&self, name: &str) -> bool {
        self.names.iter().any(|(known, _)| known.name == norm_ident(name))
    }

    /// Whether `s` is in scope by its name. An export of the standard library has the path of the original for a signature.
    pub(super) fn has(&self, s: &WorkspaceSymbol<'_>) -> bool {
        let is_same = |known: &WorkspaceSymbol<'_>| {
            let place = |s: &WorkspaceSymbol<'_>| (s.span.start_line(), s.span.start_col());
            let is_original = || s.signature.is_some_and(|path| path == item_path::full(known.path, known.crate_name));
            (place(known) == place(s) && known.resolved_path() == s.resolved_path()) || is_original()
        };
        self.names.iter().any(|(known, symbol)| known.name == norm_ident(s.name) && symbol.as_ref().is_some_and(is_same))
    }

    /// The items of the list, those of types alone with `is_type`. None for a name in `seen`, which a variable or an item of the
    /// function has. Their names are added there, but not those of a `use …::*`: another item can be imported beside them.
    pub(super) fn items(&self, is_type: bool, overlays: &OverlayManager, seen: &mut HashSet<String>) -> Vec<Value> {
        let is_offered = |known: &ScopeName| !seen.contains(&seen_as(&known.name, known.kind)) && !(is_type && is_value_kind(known.kind));
        let offered: Vec<_> = self.names.iter().filter(|(known, _)| is_offered(known)).collect();
        seen.extend(offered.iter().filter(|(known, _)| !known.is_from_glob).map(|(known, _)| seen_as(&known.name, known.kind)));
        offered.into_iter().map(|(known, symbol)| self.item(known, symbol.as_ref(), overlays)).collect()
    }

    fn item(&self, known: &ScopeName, symbol: Option<&WorkspaceSymbol<'_>>, overlays: &OverlayManager) -> Value {
        let in_text = known.target.place.as_ref().and_then(|place| Some((place, declared_at(place, overlays)?)));
        let (declared_as, detail) = match (&in_text, symbol) {
            (Some((_, (name, signature))), symbol) => (*name, signature.or(symbol.and_then(|s| s.signature))),
            (None, Some(s)) => (s.name, Some(s.signature.unwrap_or(s.path))),
            (None, None) => (known.name.as_str(), None),
        };
        let kind = kind_of(known.kind, symbol.and_then(|s| s.signature), symbol.is_some_and(|s| Some(s.crate_name) != self.krate));
        let mut item = json!({ "label": known.name, "kind": kind, "detail": detail.unwrap_or(declared_as) });
        match (&known.target.place, symbol) {
            (Some(place), _) => mark_decl(&mut item, &place.file, place.line),
            (None, Some(s)) => mark_decl(&mut item, &on_disk(s.resolved_path()), s.span.start_line()),
            (None, None) => {}
        }
        if norm_ident(declared_as) != known.name && item["data"].is_object() {
            item["data"][DECL_KEY]["name"] = json!(declared_as);
        }
        item
    }
}

/// The name and the signature of what the open text at `place` declares.
pub(super) fn declared_at<'o>(place: &LiveLocation, overlays: &'o OverlayManager) -> Option<(&'o str, Option<&'o str>)> {
    let symbols = &overlays.get(place.file.to_str()?)?.symbols;
    let found = symbols.iter().find(|s| (s.start_line, s.start_col) == (place.line, place.col))?;
    Some((&found.name, found.signature.as_deref()))
}
