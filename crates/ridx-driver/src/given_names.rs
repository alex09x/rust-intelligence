/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names that the call of a macro gives. Where a macro takes tokens (`$field:tt`) and uses them twice, the compiler says for the second
//! use that the name is at `$field`, in the body of the macro. What the name stands for there is recorded where the call has it.

use super::*;
use rustc_lexer::{FrontmatterAllowed, TokenKind};
use rustc_span::def_id::{CrateNum, LOCAL_CRATE};
use rustc_span::{BytePos, FileName, RemapPathScopeComponents, Symbol};
use std::cell::RefCell;
use std::collections::HashMap;

/// Where the item `did` is declared: its name, or all of it if it has none.
pub(crate) fn declared_at(tcx: TyCtxt<'_>, did: DefId) -> Span {
    let name = tcx.def_ident_span(did).unwrap_or_else(|| tcx.def_span(did));
    let Some(item) = tcx.opt_item_name(did).filter(|_| is_variable_at(tcx, name)) else { return name };
    // Another crate does not tell where an `extern` block is.
    let parent = tcx.opt_parent(did).filter(|&of| of.is_local() || tcx.def_kind(of) != hir::def::DefKind::ForeignMod);
    let all = tcx.def_span(did);
    let around = if all.from_expansion() { all } else { parent.map_or(all, |of| tcx.def_span(of)) };
    // A parameter is declared before it is used.
    let is_parameter = matches!(tcx.def_kind(did), hir::def::DefKind::TyParam | hir::def::DefKind::ConstParam | hir::def::DefKind::LifetimeParam);
    given_in_call(tcx, around, item, is_parameter).unwrap_or(name)
}

/// Where a call has the name `name` that the compiler has at `span`, if that is a `$name` in the body of a macro. `around` is what the
/// expansion made there.
pub(crate) fn given(tcx: TyCtxt<'_>, around: Span, span: Span, name: Symbol) -> Option<Span> {
    (around.from_expansion() && is_variable_at(tcx, span)).then(|| given_in_call(tcx, around, name, false)).flatten()
}

/// Whether the text at `span` is a `$name`, in the body of a macro that is edited.
fn is_variable_at(tcx: TyCtxt<'_>, span: Span) -> bool {
    let sources = tcx.sess.source_map();
    let file = sources.lookup_source_file(span.lo());
    // `$crate` is given by no call.
    let is_variable = |text: &str| {
        let name = text.strip_prefix('$').and_then(|rest| rest.split(|c: char| !c.is_alphanumeric() && c != '_').next());
        name.is_some_and(|name| name != "crate")
    };
    match file.src.as_deref() {
        Some(text) => text.get(file.relative_position(span.lo()).0 as usize..).is_some_and(is_variable),
        // The text of another crate is read from its file.
        None => is_edited(tcx, file.cnum) && sources.span_to_snippet(span.with_ctxt(rustc_span::SyntaxContext::root())).is_ok_and(|text| is_variable(&text)),
    }
}

/// Where the call that made `around`, or one around it, has the name `name`. `is_first`: of several places it is the first one.
fn given_in_call(tcx: TyCtxt<'_>, mut around: Span, name: Symbol, is_first: bool) -> Option<Span> {
    let sources = tcx.sess.source_map();
    while around.from_expansion() {
        let site = around.ctxt().outer_expn_data().call_site;
        let call = sources.span_to_snippet(site).ok()?;
        // Behind the name of the macro.
        let start = call.find('!').map_or(0, |at| at + 1);
        // Of two places it is not told which one the macro took.
        let at = match places(&call[start..], name.as_str())[..] {
            [at] => Some(at),
            [at, ..] if is_first => Some(at),
            _ => None,
        };
        if let Some(at) = at {
            let lo = site.lo() + BytePos((start + at.0) as u32);
            return Some(Span::new(lo, lo + BytePos(at.1 as u32), site.ctxt(), None));
        }
        around = site;
    }
    None
}

thread_local! {
    static EDITED: RefCell<HashMap<CrateNum, bool>> = RefCell::default();
}

/// Whether the sources of a crate are ones that the user edits: those of the standard library and of dependencies are not.
pub(crate) fn is_edited(tcx: TyCtxt<'_>, of: CrateNum) -> bool {
    let is_edited = || {
        let file = tcx.sess.source_map().lookup_source_file(tcx.def_span(of.as_def_id()).lo());
        let is_std = matches!(tcx.crate_name(of).as_str(), "core" | "alloc" | "std" | "proc_macro" | "test");
        !is_std && matches!(&file.name, FileName::Real(name) if !ridx_format::in_source_cache(name.path(RemapPathScopeComponents::DIAGNOSTICS)))
    };
    of == LOCAL_CRATE || EDITED.with_borrow_mut(|known| *known.entry(of).or_insert_with(is_edited))
}

/// The start and the length of each name `name` in the code `text`.
fn places(text: &str, name: &str) -> Vec<(usize, usize)> {
    let (mut at, mut found) = (0, Vec::new());
    for token in rustc_lexer::tokenize(text, FrontmatterAllowed::No) {
        let len = token.len as usize;
        let is_it = match token.kind {
            TokenKind::Ident | TokenKind::RawIdent => ridx_format::raw_names::is_token_of(&text[at..at + len], name),
            TokenKind::Lifetime { .. } => text[at..at + len] == *name,
            _ => false,
        };
        if is_it {
            found.push((at, len));
        }
        at += len;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::places;

    #[test]
    fn a_name_is_found_in_code_alone() {
        assert_eq!(places("m!(made, r#made, \"made\", /* made */ other.made, 'made: made_not)", "made"), [(3, 4), (9, 6), (42, 4)]);
        assert_eq!(places("m!(struct Of<'a, a>(&'a a, 'a'))", "'a"), [(13, 2), (21, 2)]);
    }
}
