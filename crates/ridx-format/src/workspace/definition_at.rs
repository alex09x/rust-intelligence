/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The definition at a cursor within one reader of the workspace, found through the
//! position-sorted `defs_by_pos` table of `UnitMatchIndex`, and its precedence over a reference
//! enclosing the cursor.

use super::WorkspaceIndex;
use crate::format::{DefEntry, DefKind, RefEntry};
use crate::raw_names::is_token_of;
use crate::reader::{is_synthetic_def_name, span_strictly_inside, ResolvedDefinition};

/// The path of a source of the standard library as the compiler was built from it, which its index has: `library/core/src/option.rs`.
fn in_standard_library(file: &str) -> Option<String> {
    let file = file.replace('\\', "/");
    let start = file.rfind("/rustlib/src/rust/library/").map(|at| at + "/rustlib/src/rust/".len());
    start.map(|start| file[start..].to_string()).or_else(|| file.starts_with("library/").then(|| file.clone()))
}

impl WorkspaceIndex {
    /// Only a compiled reference can supply argument names. A source-path fallback
    /// would also resolve calls the compiler removed under cfg.
    pub fn indexed_callee<'a>(&'a self, pairs: &[(usize, u32)], file: &str, line: u32, col: u32) -> Option<ResolvedDefinition<'a>> {
        self.find_indexed_definition_candidates_in_pairs(pairs, file, line, col).0
    }

    /// Resolves a definition at `(file_id, line, col)` in `reader_idx`. A pre-looked-up
    /// `inner_ref` answers unless a definition at the cursor lies inside its span (an item written
    /// inside a macro invocation or a generated call whose reference spans it); without a
    /// reference the smallest definition containing the cursor answers.
    pub fn find_def_at_in_reader<'a>(&'a self, reader_idx: usize, file_id: u32, line: u32, col: u32, inner_ref: Option<&'a RefEntry>) -> Option<ResolvedDefinition<'a>> {
        let reader = self.readers.get(reader_idx)?;
        if let Some(r) = inner_ref {
            if let Some(def) = self.definition_inside_reference_at(reader_idx, file_id, line, col, r) {
                return Some(reader.def_to_resolved(def));
            }
            return Some(reader.resolve_ref_definition(r));
        }
        self.smallest_def_at(reader_idx, file_id, line, col, None).map(|def| reader.def_to_resolved(def))
    }

    /// The smallest definition of `reader_idx` at `(file_id, line, col)` whose span lies inside the
    /// span of the reference `r`, when `r` is wide enough to enclose one. Such a definition takes
    /// precedence over the reference at the cursor.
    pub fn definition_inside_reference_at(&self, reader_idx: usize, file_id: u32, line: u32, col: u32, r: &RefEntry) -> Option<&DefEntry> {
        let reader = self.readers.get(reader_idx)?;
        if !reader.may_enclose_definition(r) {
            return None;
        }
        self.smallest_def_at(reader_idx, file_id, line, col, Some(r))
    }

    /// The smallest named definition of `reader_idx` containing `(file_id, line, col)`, restricted
    /// to definitions whose span lies inside the span of `inside` when given. The nameless
    /// crate-root module spanning the whole file is never an answer.
    pub(crate) fn smallest_def_at(&self, reader_idx: usize, file_id: u32, line: u32, col: u32, inside: Option<&RefEntry>) -> Option<&DefEntry> {
        let reader = self.readers.get(reader_idx)?;
        let defs = reader.definitions();
        let slice = self.unit_match.defs_in_file_up_to(reader_idx, file_id, line);
        let mut best: Option<(&DefEntry, u64)> = None;
        for &(_, _, def_idx) in slice {
            let Some(def) = defs.get(def_idx as usize) else {
                continue;
            };
            let def_span = def.span();
            // Span checks first; the name is read only for a definition that contains the cursor.
            if !def_span.contains(file_id, line, col)
                || !inside.is_none_or(|r| span_strictly_inside(&def_span, &r.span()))
                || is_synthetic_def_name(DefKind::from(def.kind), reader.get_str(def.name_offset()))
            {
                continue;
            }
            let size = def_span.approximate_size();
            if best.is_none_or(|(_, best_size)| size < best_size) {
                best = Some((def, size));
            }
        }
        best.map(|(def, _)| def)
    }

    pub(crate) fn find_indexed_definition_at<'a>(&'a self, file: &str, line: u32, col: u32) -> Option<ResolvedDefinition<'a>> {
        let (exact, wide, fmod) = self.find_indexed_definition_candidates(file, line, col);
        exact.or(wide).or(fmod)
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn find_indexed_definition_candidates<'a>(
        &'a self,
        file: &str,
        line: u32,
        col: u32,
    ) -> (Option<ResolvedDefinition<'a>>, Option<ResolvedDefinition<'a>>, Option<ResolvedDefinition<'a>>) {
        let pairs = self.resolved_reader_file_ids(file);
        self.find_indexed_definition_candidates_in_pairs(&pairs, file, line, col)
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn find_indexed_definition_candidates_in_pairs<'a>(
        &'a self,
        pairs: &[(usize, u32)],
        file: &str,
        line: u32,
        col: u32,
    ) -> (Option<ResolvedDefinition<'a>>, Option<ResolvedDefinition<'a>>, Option<ResolvedDefinition<'a>>) {
        let mut fallback_mod = None;
        let mut fallback_wide_ref: Option<(usize, ResolvedDefinition<'a>)> = None;
        let mut cursor_ident_cache: Option<Option<(String, u32, u32)>> = None;

        for &(i, fid) in pairs {
            let reader = &self.readers[i];
            let inner_ref = reader.find_innermost_ref_at_file_id(fid, line, col);
            let def_inside = inner_ref.and_then(|r| self.definition_inside_reference_at(i, fid, line, col, r));
            // A definition found only because its span holds the cursor (a function's whole body, a type parameter a
            // macro wrote over its whole invocation), with no reference there.
            let mut enclosing = false;
            let mut res = if let Some(def) = def_inside {
                reader.def_to_resolved(def)
            } else if let Some(r) = inner_ref {
                reader.resolve_ref_definition(r)
            } else if let Some(def) = self.smallest_def_at(i, fid, line, col, None) {
                enclosing = true;
                reader.def_to_resolved(def)
            } else if let Some(ref_def) = self.find_ref_targeting_position_in_reader(i, fid, line, col) {
                ref_def
            } else {
                continue;
            };

            // A module the cursor is only inside of. One the compiler recorded a use of is what the name there means.
            let named = def_inside.is_none() && inner_ref.is_some_and(|r| !r.is_macro_expansion());
            if res.kind == DefKind::Mod && !named && (res.start_line != line || col < res.start_col) {
                if let Some(ref_def) = self.find_ref_targeting_position_in_reader(i, fid, line, col) {
                    res = ref_def;
                } else {
                    if fallback_mod.is_none() {
                        fallback_mod = Some(res);
                    }
                    continue;
                }
            }

            let wide_ref = def_inside.is_none() && inner_ref.is_some_and(|r| reader.may_enclose_definition(r));
            // A reference an expansion wrote around the cursor is not what the name there means: `expr?` is
            // `match Try::branch(expr) { ControlFlow::Continue(v) => v, … }` with `Continue` over all of `expr?`, and
            // Ctrl+click on a name without an index of its own (a type of a dependency that did not build) went to
            // `ControlFlow::Continue` in core. A macro's invocation stays an answer.
            let generated = wide_ref && inner_ref.is_some_and(|r| r.is_macro_expansion()) && res.kind != DefKind::Macro;
            // A definition holding the cursor away from its declaration's line (deep in a function's body), or one a
            // macro wrote over its whole invocation (`tokio::select!`'s `_0`), is not what a name there means. On the
            // declaration's line (`pub fn` before the name) the item stays the answer.
            let enclosing_elsewhere = enclosing && res.kind != DefKind::Use && (res.is_macro_expansion || res.start_line != line);
            if wide_ref || (inner_ref.is_none() && res.kind == DefKind::Use) || enclosing_elsewhere {
                let ident_opt = cursor_ident_cache.get_or_insert_with(|| self.cursor_ident_at(file, line, col));
                match ident_opt {
                    Some((ref cid, _, _)) => {
                        let last = res.path.rsplit_once("::").map_or("", |(_, last)| last);
                        if !is_token_of(cid, res.name) && !is_token_of(cid, last) && cid != "self" && cid != "Self" {
                            // Not the name under the cursor: a path written in the source and a `use` item stay the
                            // answer when nothing else is.
                            if fallback_wide_ref.is_none() && !generated && !enclosing_elsewhere {
                                fallback_wide_ref = Some((i, res));
                            }
                            continue;
                        }
                    }
                    // No name at the cursor (punctuation, a word of a comment in another script) is not this one's.
                    None if generated || (enclosing_elsewhere && self.source_file_path(file).is_some()) => continue,
                    None => {}
                }
            }
            if res.kind == DefKind::Mod && res.path.is_empty() {
                (res.name, res.path) = (reader.crate_name(), reader.crate_name());
            }
            let resolved = self.finalize_reader_resolution(i, res);
            let wide_resolved = fallback_wide_ref.map(|(wi, wres)| self.finalize_reader_resolution(wi, wres));
            return (Some(resolved), wide_resolved, fallback_mod);
        }
        let wide_resolved = fallback_wide_ref.map(|(wi, wres)| self.finalize_reader_resolution(wi, wres));
        (self.definition_in_macro_at(file, line, col), wide_resolved, fallback_mod)
    }

    /// The item that the source of the standard library declares by the name at a place. Its index has no methods that it implements a trait with, as
    /// `to_string`: a use of one tells what it is.
    pub(crate) fn declared_in_standard_library<'a>(&'a self, file: &str, line: u32, col: u32) -> Option<ResolvedDefinition<'a>> {
        let stored = in_standard_library(file)?;
        let (name, start, _) = self.cursor_ident_at(file, line, col)?;
        let is_it = |def: &ResolvedDefinition<'_>| (def.start_line, def.start_col) == (line, start) && is_token_of(&name, def.name.rsplit("::").next().unwrap_or(def.name));
        let mut units = self.readers.iter().enumerate();
        let declared = units.clone().filter(|(_, reader)| matches!(reader.crate_name(), "core" | "alloc" | "std")).find_map(|(unit, reader)| {
            let def = self.smallest_def_at(unit, reader.find_file_id(&stored)?, line, start, None)?;
            Some(self.finalize_reader_resolution(unit, reader.def_to_resolved(def))).filter(is_it)
        });
        let is_function = || {
            let text = self.read_source_file(file)?;
            let before: String = text.lines().nth(line as usize - 1)?.chars().take(start as usize - 1).collect();
            Some(before.trim_end().ends_with("fn"))
        };
        if declared.is_some() || is_function() != Some(true) {
            return declared;
        }
        units.find_map(|(unit, reader)| {
            let is_file = |file: &str| in_standard_library(file).as_ref() == Some(&stored);
            let is_of = |r: &&RefEntry| r.target_line() == line && r.target_col() == start && is_file(reader.get_str(r.target_file_offset()));
            let used = reader.references().iter().find(is_of)?;
            Some(self.finalize_reader_resolution(unit, reader.resolve_ref_definition(used))).filter(is_it)
        })
    }

    /// Finds a definition at a cursor location, seamlessly resolving cross-crate references.
    pub fn find_definition_at<'a>(&'a self, file: &str, line: u32, col: u32) -> Option<ResolvedDefinition<'a>> {
        let (exact, fallback_wide_ref, fallback_mod) = self.find_indexed_definition_candidates(file, line, col);
        let written = || self.written_definition_at(file, line, col, fallback_wide_ref.as_ref());
        exact.or_else(written).or(fallback_wide_ref).or(fallback_mod).or_else(|| self.declared_in_standard_library(file, line, col))
    }

    /// The item that the path written at the cursor names. A module, a function and a macro can have one path (`pub use
    /// gen as other; other()`): which of them the name means is what the compiler recorded there, `recorded`.
    pub(crate) fn written_definition_at<'a>(&'a self, file: &str, line: u32, col: u32, recorded: Option<&ResolvedDefinition<'a>>) -> Option<ResolvedDefinition<'a>> {
        let written = self.resolve_cursor_path_at(file, line, col)?;
        Some(recorded.filter(|def| self.full_path(def) == self.full_path(&written)).cloned().unwrap_or(written))
    }
}
