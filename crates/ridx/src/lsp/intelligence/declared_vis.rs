/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Who sees an item, by the text of its declaration.

use ridx_format::{raw_names, DefKind, WorkspaceSymbol};
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Vis {
    Pub,
    /// `pub(crate)`, `pub(super)`, `pub(in …)`. A macro, by a `use` of its module: `pub(crate) use name;`.
    Crate,
    ExportedMacro,
    Private,
}

/// How `s` is declared in `file`: the text before its name, attributes on its line or the lines above (`#[inline] pub fn`,
/// `#[macro_export]`) and a `pub` alone on the line before (`pub\nfn`) taken into account.
pub(super) fn visibility(s: &WorkspaceSymbol<'_>, file: &Path) -> Vis {
    let Ok(text) = std::fs::read_to_string(file) else { return Vis::Private };
    let lines: Vec<&str> = text.lines().collect();
    let at = s.span.start_line().saturating_sub(1) as usize;
    let Some(line) = lines.get(at) else { return Vis::Private };
    let mut head = line.split(s.name).next().unwrap_or("").trim_start();
    while let Some(rest) = head.strip_prefix("#[") {
        head = rest.split_once(']').map_or("", |(_, after)| after).trim_start();
    }
    let attrs_above = lines[..at].iter().rev().map(|l| l.trim()).take_while(|l| l.starts_with("#[") || l.starts_with("///") || *l == "pub").collect::<Vec<_>>();
    if s.kind == DefKind::Macro && head.contains("macro_rules!") {
        // `#[macro_export]` on the line above, or on the macro's own line before `macro_rules!`.
        let before_macro = line.split("macro_rules!").next().unwrap_or("");
        let exported = before_macro.contains("#[macro_export") || attrs_above.iter().any(|l| l.starts_with("#[macro_export"));
        return match exported {
            true => Vis::ExportedMacro,
            false if is_named_by_a_use(&text, s.name) => Vis::Crate,
            false => Vis::Private,
        };
    }
    if head.starts_with("pub(") {
        Vis::Crate
    } else if head.starts_with("pub ") || attrs_above.first() == Some(&"pub") {
        Vis::Pub
    } else {
        Vis::Private
    }
}

/// Whether `text` has `pub(crate) use name;`, which gives a macro a path.
fn is_named_by_a_use(text: &str, name: &str) -> bool {
    raw_names::places(text, name).any(|place| {
        let line = text[..place.start].rfind('\n').map_or(0, |end| end + 1);
        let before = text[line..place.start].trim();
        before.starts_with("pub(") && before.ends_with(" use") && text[place.end..].trim_start().starts_with(';')
    })
}
