/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{IndexReader, ResolvedDefinition};
use crate::format::*;

impl<B: AsRef<[u8]>> IndexReader<B> {
    /// Find a definition by its canonical path (e.g. `stdx::panic_context::enter`).
    pub fn find_definition_by_path(&self, path: &str) -> Option<&DefEntry> {
        self.definitions().get(self.definition_index_by_path(path)? as usize)
    }

    pub(crate) fn definition_index_by_path(&self, path: &str) -> Option<u32> {
        self.definitions_at_path(path).next().map(|(index, _)| index)
    }

    /// Every definition recorded at `path`, with its number.
    pub(crate) fn definitions_at_path<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (u32, &'a DefEntry)> {
        let hash = fnv1a_64(path.as_bytes());
        let (by_hash, defs) = (self.defs_by_hash(), self.definitions());
        let same_hash = by_hash[by_hash.partition_point(|e| e.hash() < hash)..].iter().take_while(move |e| e.hash() == hash);
        same_hash.map(|e| (e.index(), &defs[e.index() as usize])).filter(move |(_, d)| self.get_str(d.path_offset()) == path)
    }

    /// The definition at `path` that is a `kind`, the one on `line` if there are several; any one there when none is. A
    /// module, a function and a macro may share their path.
    pub(crate) fn definition_like(&self, path: &str, kind: DefKind, line: u32) -> Option<&DefEntry> {
        let of_kind = self.definitions_at_path(path).filter(|(_, def)| DefKind::from(def.kind) == kind);
        let (number, _) = of_kind.min_by_key(|(_, def)| def.span().start_line() != line).or_else(|| self.definitions_at_path(path).next())?;
        self.definitions().get(number as usize)
    }

    /// Returns true when more than one definition in this shard shares `path` at distinct lines.
    pub fn has_multiple_definitions_at_path(&self, path: &str) -> bool {
        let hash = fnv1a_64(path.as_bytes());
        let defs_hash = self.defs_by_hash();
        let defs = self.definitions();
        let Ok(idx) = defs_hash.binary_search_by_key(&hash, |e| e.hash()) else {
            return false;
        };
        let mut i = idx;
        while i > 0 && defs_hash[i - 1].hash() == hash {
            i -= 1;
        }
        let mut first_loc: Option<(u32, u32, u32, u8)> = None;
        while i < defs_hash.len() && defs_hash[i].hash() == hash {
            let def = &defs[defs_hash[i].index() as usize];
            if !matches!(DefKind::from(def.kind), DefKind::StructCtor | DefKind::VariantCtor) && self.get_str(def.path_offset()) == path {
                let s = def.span();
                match first_loc {
                    None => first_loc = Some((s.file_id(), s.start_line(), s.end_line(), def.kind)),
                    Some((pf, ps, pe, pk)) if def.kind != pk || s.file_id() != pf || s.start_line() > pe + 3 || ps > s.end_line() + 3 => return true,
                    _ => {}
                }
            }
            i += 1;
        }
        false
    }

    /// Find a definition by its canonical path and exact `def_id`.
    pub fn find_definition_by_path_and_id(&self, path: &str, target_def_id: u32) -> Option<&DefEntry> {
        let hash = fnv1a_64(path.as_bytes());
        let defs_hash = self.defs_by_hash();
        let defs = self.definitions();

        if let Ok(idx) = defs_hash.binary_search_by_key(&hash, |e| e.hash()) {
            let mut i = idx;
            while i > 0 && defs_hash[i - 1].hash() == hash {
                i -= 1;
            }
            while i < defs_hash.len() && defs_hash[i].hash() == hash {
                let def = &defs[defs_hash[i].index() as usize];
                if def.def_id() == target_def_id && self.get_str(def.path_offset()) == path {
                    return Some(def);
                }
                i += 1;
            }
        }
        None
    }

    /// Resolves a `RefEntry` to its target `ResolvedDefinition`.
    pub fn resolve_ref_definition(&self, r: &RefEntry) -> ResolvedDefinition<'_> {
        let target_path = self.get_str(r.target_path_offset());
        if r.target_def_id() != u32::MAX {
            let by_hash = self.find_definition_by_path_and_id(target_path, r.target_def_id());
            if let Some(def) = by_hash.or_else(|| self.definitions().iter().find(|d| d.def_id() == r.target_def_id())) {
                return self.def_to_resolved(def);
            }
        }
        let target_file = self.get_str(r.target_file_offset());
        let target_unit = self.get_str(r.target_unit_offset());
        let target_name = target_path.rsplit("::").next().unwrap_or(target_path);
        let (line, col) = (r.target_line(), r.target_col());
        // A constructor has no definition of its own: it is where its struct is, whose name may be written `r#gen`.
        let own = self.definitions_at_path(target_path).map(|(_, def)| def.span()).find(|span| (span.start_line(), span.end_line(), span.start_col()) == (line, line, col));

        ResolvedDefinition {
            name: target_name,
            path: target_path,
            kind: DefKind::from(r.kind),
            signature: None,
            file: if !target_file.is_empty() { target_file } else { "external" },
            start_line: line,
            start_col: col,
            end_line: line,
            end_col: own.map_or(col + target_name.len() as u32, |span| span.end_col()),
            is_macro_expansion: r.is_macro_expansion(),
            is_reexport: false,
            source_root: None,
            unit_key: (!target_unit.is_empty()).then_some(target_unit),
            reader_idx: None,
        }
    }

    /// Resolves a field or variant definition at its declaration line when the index only recorded
    /// references to it (e.g. in pre-existing indices where `Field`/`Variant` were not in `definitions()`).
    pub fn find_ref_targeting_position(&self, file_id: u32, line: u32, col: u32) -> Option<ResolvedDefinition<'_>> {
        let f_str = self.get_file(file_id);
        if f_str.is_empty() {
            return None;
        }
        for r in self.references() {
            if r.target_line() == line && matches!(DefKind::from(r.kind), DefKind::Field | DefKind::Variant | DefKind::VariantCtor) && self.get_str(r.target_file_offset()) == f_str
            {
                let tp = self.get_str(r.target_path_offset());
                let name = tp.rsplit("::").next().unwrap_or(tp);
                let end_col = r.target_col() + name.chars().count() as u32;
                if col >= r.target_col() && col <= end_col {
                    let mut res = self.resolve_ref_definition(r);
                    res.is_macro_expansion = false;
                    return Some(res);
                }
            }
        }
        None
    }

    /// Returns the contiguous slice of span-sorted references inside `file_id`.
    #[inline]
    pub fn references_in_file(&self, file_id: u32) -> &[RefEntry] {
        let refs = self.references();
        let lo = refs.partition_point(|r| r.span().file_id() < file_id);
        let hi = refs.partition_point(|r| r.span().file_id() <= file_id);
        &refs[lo..hi]
    }

    /// Returns the contiguous slice of span-sorted references starting at `(file_id, start_line, start_col)`.
    #[inline]
    pub fn references_at_start(&self, file_id: u32, start_line: u32, start_col: u32) -> &[RefEntry] {
        let refs = self.references();
        let key = (file_id, start_line, start_col);
        let lo = refs.partition_point(|r| {
            let s = r.span();
            (s.file_id(), s.start_line(), s.start_col()) < key
        });
        let hi = refs.partition_point(|r| {
            let s = r.span();
            (s.file_id(), s.start_line(), s.start_col()) <= key
        });
        &refs[lo..hi]
    }

    pub(crate) fn def_to_resolved(&self, def: &DefEntry) -> ResolvedDefinition<'_> {
        let def_span = def.span();
        ResolvedDefinition {
            name: self.get_str(def.name_offset()),
            path: self.get_str(def.path_offset()),
            kind: DefKind::from(def.kind),
            signature: (def.sig_offset() != 0).then(|| self.get_str(def.sig_offset())),
            file: self.get_file(def_span.file_id()),
            start_line: def_span.start_line(),
            start_col: def_span.start_col(),
            end_line: def_span.end_line(),
            end_col: def_span.end_col(),
            is_macro_expansion: def.is_macro_expansion(),
            is_reexport: def.is_reexport(),
            source_root: None,
            unit_key: None,
            reader_idx: None,
        }
    }

    /// Find all references to a given symbol path (e.g. `thread::Builder::allow_leak`).
    /// References that are not uses of a name (`is_name_reference`) are left out.
    pub fn find_references(&self, target_path: &str) -> Vec<&RefEntry> {
        let hash = fnv1a_64(target_path.as_bytes());
        let ref_hashes = self.refs_by_target();
        let refs = self.references();
        let mut results = Vec::new();

        if let Ok(idx) = ref_hashes.binary_search_by_key(&hash, |e| e.hash()) {
            let mut i = idx;
            while i > 0 && ref_hashes[i - 1].hash() == hash {
                i -= 1;
            }
            while i < ref_hashes.len() && ref_hashes[i].hash() == hash {
                let r = &refs[ref_hashes[i].index() as usize];
                if self.get_str(r.target_path_offset()) == target_path && self.is_name_reference(r) {
                    results.push(r);
                }
                i += 1;
            }
        }
        results
    }

    /// Finds the innermost TypeEntry at a cursor position `(file, line, col)`.
    pub fn find_innermost_type_entry(&self, file: &str, line: u32, col: u32) -> Option<&TypeEntry> {
        let file_id = self.find_file_id(file)?;
        self.find_innermost_type_entry_at_file_id(file_id, line, col)
    }

    /// Finds the innermost TypeEntry at `(file_id, line, col)` without re-scanning the file table.
    pub fn find_innermost_type_entry_at_file_id(&self, file_id: u32, line: u32, col: u32) -> Option<&TypeEntry> {
        let types = self.types();
        let key = (file_id, line, col);
        let hi = types.partition_point(|e| {
            let s = e.span();
            (s.file_id(), s.start_line(), s.start_col()) <= key
        });

        let mut best: Option<(&TypeEntry, (bool, u64))> = None;
        for entry in types[..hi].iter().rev() {
            let span = entry.span();
            if span.file_id() != file_id {
                break;
            }
            if best.is_none() && line.saturating_sub(span.start_line()) > 200 {
                break;
            }
            if let Some((_, (false, best_size))) = best {
                let min_size = if line > span.start_line() { (line - span.start_line()) as u64 * 200 } else { 0 };
                if min_size > best_size {
                    break;
                }
            }
            if span.contains(file_id, line, col) {
                let size = span.approximate_size();
                let is_multiline_unit = span.start_line() != span.end_line() && self.get_str(entry.type_offset()) == "()";
                let key = (is_multiline_unit, size);
                match best {
                    None => best = Some((entry, key)),
                    Some((_, best_key)) if key < best_key => best = Some((entry, key)),
                    _ => {}
                }
            }
        }

        best.map(|(e, _)| e)
    }

    /// Retrieves the inferred expression type at a cursor position `(file, line, col)`.
    /// When nested expressions overlap, selects the tightest (innermost) span.
    pub fn type_at(&self, file: &str, line: u32, col: u32) -> Option<&str> {
        self.find_innermost_type_entry(file, line, col).map(|e| self.get_str(e.type_offset()))
    }

    /// Retrieves the inferred expression type and optional canonical owner path at `(file, line, col)`.
    /// Returns `(type_name, canonical_owner_path)`.
    pub fn type_entry_at(&self, file: &str, line: u32, col: u32) -> Option<(&str, Option<&str>)> {
        let file_id = self.find_file_id(file)?;
        self.type_entry_at_file_id(file_id, line, col)
    }

    /// Retrieves the inferred expression type and optional canonical owner path at `(file_id, line, col)`.
    pub fn type_entry_at_file_id(&self, file_id: u32, line: u32, col: u32) -> Option<(&str, Option<&str>)> {
        let entry = self.find_innermost_type_entry_at_file_id(file_id, line, col)?;
        let ty_name = self.get_str(entry.type_offset());
        let owner_offset = entry.owner_path_offset();
        let owner = if owner_offset != 0 {
            let s = self.get_str(owner_offset);
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        } else {
            None
        };
        Some((ty_name, owner))
    }

    /// Find all definitions belonging to an owner (canonical type path or module path).
    ///
    /// Performs binary search on the 64-bit FNV-1a hash of `owner`, with full collision
    /// verification against the interned canonical owner string.
    pub fn find_definitions_by_owner(&self, owner: &str) -> Vec<&DefEntry> {
        let owner_entries = self.defs_by_owner();
        if owner_entries.is_empty() || owner.is_empty() || owner.starts_with("scope:") {
            return Vec::new();
        }
        let hash = fnv1a_64(owner.as_bytes());
        let defs = self.definitions();
        let mut results = Vec::new();

        if let Ok(idx) = owner_entries.binary_search_by_key(&hash, |e| e.hash()) {
            let mut start = idx;
            while start > 0 && owner_entries[start - 1].hash() == hash {
                start -= 1;
            }
            let mut i = start;
            while i < owner_entries.len() && owner_entries[i].hash() == hash {
                let entry = &owner_entries[i];
                if self.get_str(entry.owner_path_offset()) == owner {
                    let def_idx = entry.def_index() as usize;
                    if def_idx < defs.len() {
                        results.push(&defs[def_idx]);
                    }
                }
                i += 1;
            }
        }

        results
    }

    /// Find all canonical owners associated with a definition index.
    pub fn find_owners_by_def_index(&self, def_index: u32) -> Vec<&str> {
        let mut owners = Vec::new();
        for entry in self.defs_by_owner() {
            if entry.def_index() == def_index {
                let s = self.get_str(entry.owner_path_offset());
                if !s.is_empty() && !s.starts_with("scope:") && !owners.contains(&s) {
                    owners.push(s);
                }
            }
        }
        owners
    }

    /// Returns the lexical enclosing scope coordinates `(start_line, start_col, end_line, end_col)`
    /// for a definition index if recorded.
    pub fn type_param_scope(&self, def_index: u32) -> Option<(u32, u32, u32, u32)> {
        for entry in self.defs_by_owner() {
            if entry.def_index() == def_index {
                let s = self.get_str(entry.owner_path_offset());
                if let Some(rest) = s.strip_prefix("scope:") {
                    let mut parts = rest.split(':');
                    if let (Some(sl), Some(sc), Some(el), Some(ec)) = (
                        parts.next().and_then(|p| p.parse().ok()),
                        parts.next().and_then(|p| p.parse().ok()),
                        parts.next().and_then(|p| p.parse().ok()),
                        parts.next().and_then(|p| p.parse().ok()),
                    ) {
                        return Some((sl, sc, el, ec));
                    }
                }
            }
        }
        None
    }

    /// Finds a generic type parameter (`DefKind::TyParam`) in the specified file matching `name`
    /// whose enclosing item span contains `(line, col)`.
    pub fn find_type_param_in_scope(&self, file: &str, name: &str, line: u32, col: u32) -> Option<(&DefEntry, u32)> {
        let file_id = self.find_file_id(file)?;
        let mut best: Option<(&DefEntry, u32, u64)> = None;

        for (idx, def) in self.definitions().iter().enumerate() {
            if def.kind != DefKind::TyParam as u8 || def.span().file_id() != file_id || self.get_str(def.name_offset()) != name {
                continue;
            }
            if let Some(size) = self.check_type_param_scope(file_id, idx as u32, def, line, col) {
                if best.is_none_or(|(_, _, best_size)| size < best_size) {
                    best = Some((def, idx as u32, size));
                }
            }
        }
        best.map(|(d, idx, _)| (d, idx))
    }

    pub(crate) fn check_type_param_scope(&self, file_id: u32, idx: u32, def: &DefEntry, line: u32, col: u32) -> Option<u64> {
        if let Some((sl, sc, el, ec)) = self.type_param_scope(idx) {
            if (line > sl || (line == sl && col >= sc)) && (line < el || (line == el && col <= ec)) {
                return Some(((el.saturating_sub(sl)) as u64) * 10_000 + ((ec.saturating_sub(sc)) as u64));
            }
        }
        let span = def.span();
        if let Some((parent_path, _)) = self.get_str(def.path_offset()).rsplit_once("::") {
            if let Some(parent_def) = self.find_definition_by_path(parent_path) {
                let p = parent_def.span();
                let in_range = p.file_id() == file_id
                    && (line > p.start_line() || (line == p.start_line() && col >= p.start_col()))
                    && (line < p.end_line() || (line == p.end_line() && col <= p.end_col()));
                return in_range.then(|| p.approximate_size());
            }
        }
        (line >= span.start_line() && line <= span.end_line()).then(|| span.approximate_size())
    }
}
