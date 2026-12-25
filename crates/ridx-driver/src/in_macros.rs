/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the names in the bodies of macros (`macro_rules!`) stand for. The code that a call makes is recorded where the call is: `Limit` in the
//! body of `limits!` was no reference, nor was `fn size` there a method of the trait. The compiler knows of each name where it was written.
//! One name in a body can stand for several things, a different one for each call.

use super::given_names::is_edited;
use super::*;
use ridx_format::{raw_names, PlaceInMacro, Written};
use rustc_metadata::creader::{CStore, LoadedMacro};
use rustc_span::def_id::LOCAL_CRATE;
use rustc_span::{BytePos, ExpnKind, SyntaxContext};
use std::collections::{HashMap, HashSet};

/// What is known of the macros whose calls made code of this crate.
#[derive(Default)]
pub(crate) struct Known {
    /// Whether a macro is a `macro_rules!`.
    is_declarative: HashMap<DefId, bool>,
    /// The names that were looked at, by their bytes and what they stand for: most calls of a macro say the same.
    looked_at: HashSet<(BytePos, BytePos, Target, bool)>,
    /// The names recorded: file, line, column, and what each stands for, by its path and where it is declared.
    seen: HashSet<(String, u32, u32, String, BytePos)>,
}

/// What a name stands for: an item, or the variable with its name at a byte.
#[derive(PartialEq, Eq, Hash)]
enum Target {
    Item(DefId),
    Variable(BytePos),
}

/// A name in the body of a macro.
struct Place {
    file: String,
    is_of_other_crate: bool,
    start: (u32, u32),
    end: (u32, u32),
    text: String,
}

/// What such a name stands for.
struct Meaning {
    path: String,
    name: rustc_span::Symbol,
    kind: RDefKind,
    def_id: Option<u32>,
    unit: Option<String>,
    /// Where it is declared.
    span: Span,
}

impl<'tcx> HirVisitor<'tcx> {
    /// Records that the name at `span`, if the body of a macro has it, stands for `res`. `is_named_there`: see `written`.
    pub(crate) fn note_in_macro(&mut self, span: Span, res: Res, is_named_there: bool) {
        let target = match res {
            Res::Def(_, did) if self.is_in_macro(span) || self.is_named_elsewhere(span, did) => Target::Item(did),
            Res::Local(id) if self.is_in_macro(span) => Target::Variable(self.tcx.hir_ident(id).span.lo()),
            _ => return,
        };
        if !self.in_macros.looked_at.insert((span.lo(), span.hi(), target, is_named_there)) {
            return;
        }
        let meaning = match res {
            Res::Def(kind, did) => self.meaning_of(kind, did),
            Res::Local(id) => self.meaning_of_variable(id),
            _ => None,
        };
        if let Some(meaning) = meaning {
            self.note_meaning(span, &meaning, is_named_there, false);
        }
    }

    /// Records that the body of a macro has the declaration of `did` at `span`, if one has.
    pub(crate) fn note_declared_in_macro(&mut self, span: Span, kind: hir::def::DefKind, did: DefId) {
        if !self.is_in_macro(span) {
            return;
        }
        if let Some(meaning) = self.meaning_of(kind, did) {
            self.note_meaning(span, &meaning, false, true);
        }
    }

    /// Records the variable that the pattern `pat` declares, if the body of a macro has its name.
    pub(crate) fn note_variable_in_macro(&mut self, pat: &hir::Pat<'tcx>) {
        let hir::PatKind::Binding(_, id, name, _) = pat.kind else { return };
        if !self.is_in_macro(name.span) {
            return;
        }
        if let Some(meaning) = self.meaning_of_variable(id) {
            self.note_meaning(name.span, &meaning, false, true);
        }
    }

    /// Whether a macro made the code at `span`, in a crate that is edited. The code of a derive is none that a name in the sources stands for.
    fn is_made(&self, span: Span) -> bool {
        span.from_expansion() && self.package_root.is_none() && !self.in_derived_impl
    }

    /// Whether the tokens at `span` are from the body of a macro that the user can edit, and not what a call gave it.
    pub(crate) fn is_in_macro(&mut self, span: Span) -> bool {
        if !self.is_made(span) {
            return false;
        }
        // All tokens that an expansion marks as its own are those of the body. When another macro made the macro, they can be from its call.
        let expansion = span.ctxt().outer_expn_data();
        let (ExpnKind::Macro(..), Some(of)) = (expansion.kind, expansion.macro_def_id) else { return false };
        is_edited(self.tcx, of.krate) && self.is_declarative(of) && is_edited(self.tcx, self.tcx.sess.source_map().lookup_source_file(span.lo()).cnum)
    }

    /// Whether the tokens at `span` are from the body of a macro that is not edited, and name an item that is: `'de` in one that has to be
    /// called in an `impl<'de>`. A rename cannot change them.
    fn is_named_elsewhere(&mut self, span: Span, did: DefId) -> bool {
        if !self.is_made(span) || !is_edited(self.tcx, did.krate) {
            return false;
        }
        let expansion = span.ctxt().outer_expn_data();
        let (ExpnKind::Macro(..), Some(of)) = (expansion.kind, expansion.macro_def_id) else { return false };
        // What the macro declares itself has its name there alone.
        !is_edited(self.tcx, of.krate) && !crate::given_names::declared_at(self.tcx, did).from_expansion() && self.is_declarative(of)
    }

    fn is_declarative(&mut self, of: DefId) -> bool {
        let tcx = self.tcx;
        let is_declarative = || match of.as_local() {
            Some(local) => matches!(tcx.hir_node_by_def_id(local), hir::Node::Item(hir::Item { kind: hir::ItemKind::Macro(..), .. })),
            None => matches!(CStore::from_tcx(tcx).load_macro_untracked(tcx, of), LoadedMacro::MacroDef { .. }),
        };
        *self.in_macros.is_declarative.entry(of).or_insert_with(is_declarative)
    }

    fn meaning_of(&self, kind: hir::def::DefKind, did: DefId) -> Option<Meaning> {
        let name = self.tcx.opt_item_name(did)?;
        Some(Meaning {
            path: item_path(self.tcx, did),
            name,
            kind: map_def_kind(kind),
            def_id: did.as_local().map(|did| did.local_def_index.as_u32()),
            unit: self.krate_to_unit.get(&did.krate).cloned(),
            span: crate::given_names::declared_at(self.tcx, did),
        })
    }

    fn meaning_of_variable(&self, id: HirId) -> Option<Meaning> {
        let hir::Node::Pat(hir::Pat { kind: hir::PatKind::Binding(_, _, name, _), .. }) = self.tcx.hir_node(id) else { return None };
        // One that a body declares is there, and not where the macro is called.
        let span = if self.place_of(name.span).is_some() { name.span.with_ctxt(SyntaxContext::root()) } else { name.span };
        let unit = self.krate_to_unit.get(&LOCAL_CRATE).cloned();
        Some(Meaning { path: name.to_string(), name: name.name, kind: RDefKind::Local, def_id: None, unit, span })
    }

    /// Where the tokens at `span` are written.
    fn place_of(&self, span: Span) -> Option<Place> {
        let span = span.with_ctxt(SyntaxContext::root());
        let sources = self.tcx.sess.source_map();
        let text = sources.span_to_snippet(span).ok()?;
        let (file, start_line, start_col, end_line, end_col, _) = resolve_span_coords(self.tcx, span, None)?;
        let is_of_other_crate = sources.lookup_source_file(span.lo()).cnum != LOCAL_CRATE;
        // The files of this crate are relative to where it is compiled.
        let file = if is_of_other_crate { std::path::absolute(&file).ok()?.to_str()?.to_string() } else { file };
        Some(Place { file, is_of_other_crate, start: (start_line, start_col), end: (end_line, end_col), text })
    }

    fn note_meaning(&mut self, span: Span, meaning: &Meaning, is_named_there: bool, is_declaration: bool) {
        self.note_place(span, meaning, is_named_there, is_declaration);
        // A string that is formatted can have the name again.
        for other in crate::format_refs::same_in_string(self.tcx, span.with_ctxt(SyntaxContext::root())) {
            self.note_place(other, meaning, is_named_there, is_declaration);
        }
    }

    fn note_place(&mut self, span: Span, meaning: &Meaning, is_named_there: bool, is_declaration: bool) {
        let Some(place) = self.place_of(span) else { return };
        // The compiler has places in a body for what `Self` and `$name` stand for, too.
        let written = match place.text.trim_start_matches('\'') {
            text if !crate::written::is_name(text) => return,
            text if raw_names::is_token_of(text, meaning.name.as_str().trim_start_matches('\'')) => Written::Name,
            _ if is_named_there => Written::OtherName,
            _ => return,
        };
        if !self.in_macros.seen.insert((place.file.clone(), place.start.0, place.start.1, meaning.path.clone(), meaning.span.lo())) {
            return;
        }
        let target = resolve_span_coords(self.tcx, meaning.span, self.package_root.as_deref());
        let (target_file, target_line, target_col) = target.map_or((None, 0, 0), |(file, line, col, ..)| (Some(file), line, col));
        // A variable of the body is in the file of that, and no item by which another shard would tell its file.
        let is_of_body = meaning.kind == RDefKind::Local && target_file.as_deref().is_some_and(|file| Path::new(&place.file).ends_with(file));
        let target_file = if is_of_body { Some(place.file.clone()) } else { target_file };
        let reference = RawReference {
            file: place.file,
            start_line: place.start.0,
            start_col: place.start.1,
            end_line: place.end.0,
            end_col: place.end.1,
            target_def_id: meaning.def_id,
            target_path: meaning.path.clone(),
            target_unit: meaning.unit.clone(),
            target_file,
            target_line,
            target_col,
            kind: meaning.kind,
            is_write: false,
            is_macro_expansion: false,
        };
        self.writer.add_name_in_macro(reference, written, PlaceInMacro { is_of_other_crate: place.is_of_other_crate, is_declaration });
    }

    /// Records the name of the macro that a call in the body of another one is of. The call is the bytes `name` behind the start of `site`.
    pub(crate) fn note_call_in_macro(&mut self, site: Span, (start, len): (usize, usize), did: DefId) {
        let lo = site.lo() + BytePos(start as u32);
        self.note_in_macro(Span::new(lo, lo + BytePos(len as u32), site.ctxt(), None), Res::Def(self.tcx.def_kind(did), did), true);
    }
}
