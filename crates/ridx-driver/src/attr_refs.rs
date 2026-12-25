/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A macro's name where it is written (`m!(..)`, `#[tokio::test]`, `#[derive(Deserialize)]`) is a reference to the
//! macro. Expansion removes the call from the HIR. Often nothing in the code it made says so either: `$e` leaves the
//! argument alone, `$e * 2` an operator and a literal. The compiler's table of expansions names every call.

use super::*;
use ridx_format::raw_names;
use rustc_span::hygiene::{ExpnData, ExpnKind, LocalExpnId, MacroKind};
use rustc_span::BytePos;

impl HirVisitor<'_> {
    /// Records the macro of every call written in this crate's sources.
    pub(crate) fn note_macro_calls(&mut self) {
        // The ids are handed out in order, so the next one bounds those in use.
        let end = LocalExpnId::fresh_empty().as_u32();
        for id in (1..end).map(LocalExpnId::from_u32) {
            // An id whose expansion never happened (a crate with errors) has no data, and asking for it panics.
            if !id.to_expn_id().expn_hash().is_root() {
                self.note_macro_call(&id.expn_data());
            }
        }
    }

    /// Records the macro named at the call site of an expansion. A call the expansion of another macro makes
    /// (`info_span!` calls `span!`) is not written in the sources. Macros of the standard library are left out:
    /// the paths of its derives (`derive(Clone)`) are the paths of their traits.
    fn note_macro_call(&mut self, data: &ExpnData) {
        let site = data.call_site;
        let (&ExpnKind::Macro(kind, _), Some(did)) = (&data.kind, data.macro_def_id) else { return };
        if site.is_dummy() || matches!(self.tcx.crate_name(did.krate).as_str(), "core" | "std" | "alloc") {
            return;
        }
        // One in the body of a macro is no call that the sources have here.
        if site.from_expansion() && !self.is_in_macro(site) {
            return;
        }
        let Ok(text) = self.tcx.sess.source_map().span_to_snippet(site) else { return };
        let bang = kind == MacroKind::Bang;
        let Some((start, len)) = (if bang { bang_macro_name_in(&text) } else { macro_name_in(&text) }) else { return };
        // The name of a function-like call may be an alias (`use m as n; n!()`), as a path's is. An attribute's or a
        // derive's span may lie elsewhere, so only the macro's own name is taken there.
        if !bang && self.tcx.opt_item_name(did).is_none_or(|n| !raw_names::is_token_of(&text[start..start + len], n.as_str())) {
            return;
        }
        if site.from_expansion() {
            self.note_call_in_macro(site, (start, len), did);
            return;
        }
        let lo = site.lo() + BytePos(start as u32);
        self.add_ref_from_res(site.with_lo(lo).with_hi(lo + BytePos(len as u32)), Res::Def(self.tcx.def_kind(did), did));
    }
}

/// Byte offset and length of the macro's name in the text of a function-like macro call
/// (`tracing::info_span!("x")` → `info_span`, `pin! (fut)` → `pin`).
pub(crate) fn bang_macro_name_in(text: &str) -> Option<(usize, usize)> {
    last_name_of(text[..text.find('!')?].trim_end())
}

/// Byte offset and length of the macro's name in the text of an attribute or derive path
/// (`#[tokio::test(flavor = "x")]` → `test`, `serde::Deserialize` → `Deserialize`).
pub(crate) fn macro_name_in(text: &str) -> Option<(usize, usize)> {
    let body_start = if text.starts_with("#[") { 2 } else { 0 };
    let body = &text[body_start..];
    let end = body.find(|c: char| c == '(' || c == ']' || c == '=' || c.is_whitespace()).unwrap_or(body.len());
    last_name_of(&body[..end]).map(|(start, len)| (body_start + start, len))
}

/// Byte offset and length of the last name of a path, with the `r#` it is written with, as the compiler's own places of
/// names have it.
fn last_name_of(path: &str) -> Option<(usize, usize)> {
    let name = raw_names::token_at(path, path.len())?;
    (name.start == 0 || path[..name.start].ends_with("::")).then_some((name.start, name.len()))
}

#[cfg(test)]
mod tests {
    use super::{bang_macro_name_in, macro_name_in};

    #[test]
    fn finds_the_macro_name_in_function_like_calls() {
        assert_eq!(bang_macro_name_in("tracing::info_span!(\"x\")"), Some((9, 9)));
        assert_eq!(bang_macro_name_in("pin! (fut)"), Some((0, 3)));
        assert_eq!(bang_macro_name_in("snapbox::file![\"a.rs\"]"), Some((9, 4)));
        assert_eq!(bang_macro_name_in("old::r#gen!()"), Some((5, 5)));
        assert_eq!(bang_macro_name_in("r#type!()"), Some((0, 6)));
        assert_eq!([bang_macro_name_in("no_bang(x)"), bang_macro_name_in("a b!()"), bang_macro_name_in("$name!()")], [None; 3]);
    }

    #[test]
    fn finds_the_macro_name_in_attribute_and_derive_paths() {
        assert_eq!(macro_name_in("#[tokio::test]"), Some((9, 4)));
        assert_eq!(macro_name_in("#[tokio::test(flavor = \"multi_thread\")]"), Some((9, 4)));
        assert_eq!(macro_name_in("Deserialize"), Some((0, 11)));
        assert_eq!(macro_name_in("serde::Serialize"), Some((7, 9)));
        assert_eq!([macro_name_in("#[old::r#gen(1)]"), macro_name_in("r#type")], [Some((7, 5)), Some((0, 6))]);
    }
}
