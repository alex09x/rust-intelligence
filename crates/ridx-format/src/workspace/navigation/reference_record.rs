/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The two steps shared by every reference lookup of a reader: the check of the definition a
//! reference without a target unit points at, and the recording of a reference once. And what
//! the index knows of a name that a rename found by the text.

use super::*;
use crate::format::{RefEntry, Written};
use memmap2::Mmap;
use std::borrow::Cow;
use std::collections::HashSet;

/// The definition a lookup targets: its file as the index spells it, its full path, its line.
pub(super) type DefCoords = (String, String, u32);

/// Optional target definition metadata used to filter out path collisions (such as field vs
/// method of the same name, block-local duplicate paths, or outer macro-callsite spans).
#[derive(Clone, Default)]
pub(super) struct ReferenceTarget<'a> {
    pub kind: Option<DefKind>,
    pub name: Option<&'a str>,
    pub coords: Option<DefCoords>,
    pub disambiguate_line: bool,
    pub is_qualified_path: bool,
}

type SeenKey = (PathBuf, u32, u32, u32, u32);

/// Checks whether `r` matches the target definition kind, token width, and definition line.
pub(super) fn matches_reference_target(reader: &IndexReader<Mmap>, r: &RefEntry, target: &ReferenceTarget<'_>) -> bool {
    let r_kind = DefKind::from(r.kind);
    if let Some(t_kind) = target.kind {
        if r_kind != DefKind::Other
            && ((t_kind == DefKind::Field) != (r_kind == DefKind::Field)
                || (t_kind == DefKind::Local) != (r_kind == DefKind::Local)
                || (t_kind == DefKind::TyParam) != (r_kind == DefKind::TyParam)
                || (t_kind == DefKind::ConstParam) != (r_kind == DefKind::ConstParam))
        {
            return false;
        }
    } else if r_kind == DefKind::Local && target.is_qualified_path {
        return false;
    }

    if r_kind != DefKind::Macro && target.kind != Some(DefKind::Macro) {
        let span = r.span();
        if span.end_line() != span.start_line() {
            return false;
        }
        let name = target.name.unwrap_or_else(|| {
            let p = reader.get_str(r.target_path_offset());
            p.rsplit("::").next().unwrap_or(p)
        });
        let width = span.end_col().saturating_sub(span.start_col()) as usize;
        let as_wide = r.has_name(name);
        if r.is_macro_expansion() {
            if !as_wide {
                return false;
            }
            if r_kind == DefKind::Variant && name == "Ready" && reader.get_str(r.target_path_offset()).ends_with("Poll::Ready") {
                return false;
            }
        } else if target.name.is_some() {
            let valid_width = width == 0
                || as_wide
                || r.written() == Written::OtherName
                // `Self` (four columns) naming the type of the enclosing impl.
                || (width == 4 && matches!(r_kind, DefKind::Mod | DefKind::StructCtor | DefKind::Struct | DefKind::Enum | DefKind::Union))
                || (width == 5 && r_kind == DefKind::Mod)
                || (width == 1 && r_kind == DefKind::Fn && r.target_def_id() != 0)
                || r_kind == DefKind::Use;
            if !valid_width {
                return false;
            }
        } else if !as_wide && r.written() == Written::Unknown && width == name.chars().count() + 2 {
            return false;
        }
    }

    if target.kind == Some(DefKind::Local) || target.disambiguate_line {
        if let Some(ref coords) = target.coords {
            if !points_at_definition(reader, r, coords) {
                return false;
            }
        }
    }

    true
}

/// Whether the reference `r` of `reader`, which records no target unit, points at the
/// definition `coords`: its target line and target file agree where it records them.
pub(super) fn points_at_definition(reader: &IndexReader<Mmap>, r: &RefEntry, coords: &DefCoords) -> bool {
    let (def_file, def_full, def_line) = coords;
    if r.target_line() != 0 && r.target_line() != *def_line {
        return false;
    }
    if r.target_file_offset() != 0 {
        let ref_file = reader.get_str(r.target_file_offset());
        if !ref_file.is_empty() && !def_file.is_empty() {
            let r_p = Path::new(ref_file);
            if r_p != Path::new(def_file) && r_p != Path::new(def_full) && !ref_file.ends_with(def_file.as_str()) && !def_file.ends_with(ref_file) {
                return false;
            }
        }
    }
    true
}

impl WorkspaceIndex {
    /// Whether the index knows the name `name` at this place of a file, which its readers have as `files`, for that of another item
    /// than the one with the full path `path`.
    pub(super) fn is_of_another(&self, files: &[(usize, u32)], place: (u32, u32), name: &str, path: &str) -> bool {
        let there = self.named_at(files, place, name);
        let is_it = |(kind, there): &(DefKind, Cow<'_, str>)| !matches!(kind, DefKind::Local | DefKind::TyParam | DefKind::ConstParam) && there == path;
        !there.is_empty() && !there.iter().any(is_it)
    }

    /// Whether the index knows what the name `name` is at this place (a line and a column from 1) of a file, which its readers have as
    /// `files`.
    pub fn is_known_at(&self, files: &[(usize, u32)], place: (u32, u32), name: &str) -> bool {
        !self.named_at(files, place, name).is_empty()
    }

    /// Whether the index has a local variable under the name `name` at this place.
    pub fn is_variable_at(&self, files: &[(usize, u32)], place: (u32, u32), name: &str) -> bool {
        self.named_at(files, place, name).iter().any(|(kind, _)| *kind == DefKind::Local)
    }

    /// Where the local variable is declared that the index has under the name `name` at this place: the line and the column of its pattern.
    pub fn variable_declared_at(&self, files: &[(usize, u32)], (line, col): (u32, u32), name: &str) -> Option<(u32, u32)> {
        let uses = files.iter().flat_map(|&(idx, fid)| self.readers[idx].references_at_start(fid, line, col));
        let mut variables = uses.filter(|r| DefKind::from(r.kind) == DefKind::Local && r.has_name(name));
        variables.next().map(|r| (r.target_line(), r.target_col()))
    }

    /// The kinds and full paths of what the index has under the name `name` at this place.
    fn named_at(&self, files: &[(usize, u32)], (line, col): (u32, u32), name: &str) -> Vec<(DefKind, Cow<'_, str>)> {
        let mut all = Vec::new();
        for &(idx, fid) in files {
            let reader = &self.readers[idx];
            let last = |path: &str| path.rsplit("::").next() == Some(name);
            // Code that a macro made can be about any item at the place of the name.
            let is_use = |r: &&RefEntry| {
                let is_written = !r.is_macro_expansion() || last(reader.get_str(r.target_path_offset()));
                let is_name = r.written() == Written::OtherName || r.has_name(name);
                r.span().end_line() == line && is_name && is_written && reader.is_name_reference(r)
            };
            let uses = reader.references_at_start(fid, line, col).iter().filter(is_use).map(|r| (r.kind, r.target_path_offset()));
            let defs = self.unit_match.defs_in_file_up_to(idx, fid, line).iter().rev().take_while(|&&(_, start, _)| start == line);
            let defs = defs.filter_map(|&(_, _, def)| reader.definitions().get(def as usize));
            let defs = defs.filter(|def| def.span().start_col() == col && reader.get_str(def.name_offset()) == name).map(|def| (def.kind, def.path_offset()));
            all.extend(uses.chain(defs).map(|(kind, path)| (DefKind::from(kind), reader.complete(reader.get_str(path)))));
        }
        all
    }
}

/// Records the reference `r` of `reader` in `out`, unless a reference over the same span of the
/// same file was recorded before.
pub(super) fn push_reference<'a>(
    reader: &'a IndexReader<Mmap>,
    r: &RefEntry,
    (reader_crate, reader_unit, source_root): (&'a str, Option<&'a str>, Option<&'a Path>),
    seen: &mut HashSet<SeenKey>,
    out: &mut Vec<WorkspaceReference<'a>>,
) {
    let span = r.span();
    let file = reader.get_file(span.file_id());
    let resolved_path = {
        let p = Path::new(file);
        if p.is_absolute() {
            p.to_path_buf()
        } else if let Some(root) = source_root {
            crate::format::join_resolving_overlap(root, p)
        } else {
            p.to_path_buf()
        }
    };
    let key = (resolved_path, span.start_line(), span.start_col(), span.end_line(), span.end_col());
    if !seen.insert(key) {
        return;
    }
    out.push(WorkspaceReference {
        crate_name: reader_crate,
        file,
        span,
        kind: DefKind::from(r.kind),
        is_write: r.is_write != 0,
        is_macro_expansion: r.is_macro_expansion(),
        written: r.written(),
        source_root,
        unit_key: reader_unit,
    });
}
