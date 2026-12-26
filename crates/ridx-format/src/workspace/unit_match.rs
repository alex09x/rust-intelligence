/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Precomputed indices for cross-unit and cross-crate reference matching.
//!
//! Provides O(1) unit matching across workspace crates, avoiding quadratic scans
//! over readers and extern unit mappings.

use super::DependencyShardInfo;
use crate::format::{DefEntry, DefKind};
use crate::reader::{IndexReader, ResolvedDefinition};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

pub(crate) type ReachableCache = (Vec<(usize, usize)>, Vec<Vec<u64>>);
pub(crate) type FieldVariantDeclRefs = Vec<(u32, u32, u32, u32)>;
/// Per item name, the string offsets of a reader's reference targets that name an implementation's item
/// (`<T as Trait>::item`, `m::<impl Trait for T>::item`).
pub(crate) type QualifiedItemTargets = HashMap<Box<str>, Vec<u32>>;

/// The builds that `dependencies` stand for, each with the one that does: the unit keys of both.
pub(crate) fn same_as(dependencies: &[DependencyShardInfo]) -> HashMap<String, String> {
    dependencies.iter().flat_map(|of| of.stands_for.iter().map(|other| (other.clone(), of.unit_key.clone()))).collect()
}

/// Precomputed lookup index for workspace unit matching and file-scoped definition positions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitMatchIndex {
    reader_fingerprints: Vec<(u32, u32, u64, u32)>,
    pub(crate) crate_version_counts: HashMap<String, usize>,
    unit_to_version: HashMap<(String, String), String>,
    crate_defined_units: HashMap<String, HashSet<String>>,
    crate_all_units: HashMap<String, HashSet<String>>,
    pub(crate) unit_to_readers: HashMap<String, Vec<usize>>,
    pub(crate) crate_to_readers: HashMap<String, Vec<usize>>,
    pub(crate) file_to_readers: HashMap<String, Vec<(usize, u32)>>,
    /// Stored spellings with `.`, `..`, `//` or a `/` at the end by their lexical reading (`crates/core/src/../../../src/a.rs` as `src/a.rs`).
    pub(crate) dotted_files: HashMap<String, Vec<(usize, u32)>>,
    reader_has_special_files: Vec<bool>,
    /// Which readers have a `\\` in a stored spelling. On Windows it separates directories too.
    reader_has_backslashes: Vec<bool>,
    defs_by_pos: Vec<Vec<(u32, u32, u32)>>,
    pub(crate) assoc_ty_defs: Arc<Vec<OnceLock<Vec<u32>>>>,
    pub(crate) field_variant_decl_refs: Arc<Vec<OnceLock<FieldVariantDeclRefs>>>,
    pub(crate) qualified_item_targets: Arc<Vec<OnceLock<QualifiedItemTargets>>>,
    pub(crate) resolved_uks: Vec<Option<String>>,
    /// See [`same_as`].
    pub(crate) same_as: HashMap<String, String>,
    pub(crate) reachable_reader_bits: Arc<OnceLock<ReachableCache>>,
}

#[inline]
fn reader_fingerprint<B: AsRef<[u8]>>(r: &IndexReader<B>) -> (u32, u32, u64, u32) {
    let h = r.header();
    (h.files_count, h.defs_count, h.string_pool_len, h.crate_name_offset)
}

/// Whether another spelling of `path` has nothing less. A hidden folder is no `.`: `~/.rustup/toolchains`.
#[inline]
fn is_plain(path: &str) -> bool {
    let has_dots = || path.starts_with("./") || path.contains("/./") || path.contains("/../") || path.ends_with("/.") || path.ends_with("/..");
    !(path.contains("//") || path.contains('\\') || path.ends_with('/') || has_dots())
}

impl UnitMatchIndex {
    /// Builds a precomputed `UnitMatchIndex` from the workspace readers and metadata.
    pub fn build<B: AsRef<[u8]>>(readers: &[IndexReader<B>], unit_keys: &[Option<String>], reader_extern_units: &[HashMap<String, String>]) -> Self {
        Self::build_with(readers, unit_keys, reader_extern_units, HashMap::new())
    }

    /// Builds a precomputed `UnitMatchIndex`; which shards a shard reaches is worked out when it is asked for (see `reachability`).
    /// `same_as` has the units that a shard of another one stands for.
    pub fn build_with<B: AsRef<[u8]>>(
        readers: &[IndexReader<B>],
        unit_keys: &[Option<String>],
        reader_extern_units: &[HashMap<String, String>],
        same_as: HashMap<String, String>,
    ) -> Self {
        let mut reader_fingerprints = Vec::with_capacity(readers.len());
        let mut versions_by_crate: HashMap<String, HashSet<String>> = HashMap::new();
        let mut unit_to_version: HashMap<(String, String), String> = HashMap::new();
        let mut crate_defined_units: HashMap<String, HashSet<String>> = HashMap::new();
        let mut crate_all_units: HashMap<String, HashSet<String>> = HashMap::new();
        let mut unit_to_readers: HashMap<String, Vec<usize>> = HashMap::new();
        let mut crate_to_readers: HashMap<String, Vec<usize>> = HashMap::new();
        let mut file_to_readers: HashMap<String, Vec<(usize, u32)>> = HashMap::with_capacity(readers.len() * 2);
        let mut dotted_files: HashMap<String, Vec<(usize, u32)>> = HashMap::new();
        let mut reader_has_special_files: Vec<bool> = Vec::with_capacity(readers.len());
        let mut reader_has_backslashes: Vec<bool> = Vec::with_capacity(readers.len());
        let mut defs_by_pos: Vec<Vec<(u32, u32, u32)>> = Vec::with_capacity(readers.len());
        let assoc_ty_defs = Arc::new((0..readers.len()).map(|_| OnceLock::new()).collect());
        let field_variant_decl_refs = Arc::new((0..readers.len()).map(|_| OnceLock::new()).collect());
        let mut resolved_uks: Vec<Option<String>> = Vec::with_capacity(readers.len());

        for (j, r) in readers.iter().enumerate() {
            reader_fingerprints.push(reader_fingerprint(r));
            let crate_name = r.crate_name();
            crate_to_readers.entry(crate_name.to_string()).or_default().push(j);
            let ver = r.crate_version();
            if !ver.is_empty() {
                versions_by_crate.entry(crate_name.to_string()).or_default().insert(ver.to_string());
            }
            let uk_opt = unit_keys.get(j).and_then(|u| u.as_deref()).filter(|s| !s.is_empty()).or_else(|| Some(r.unit_key()).filter(|s| !s.is_empty()));
            if let Some(uk) = uk_opt {
                if !ver.is_empty() {
                    unit_to_version.insert((crate_name.to_string(), uk.to_string()), ver.to_string());
                }
                crate_defined_units.entry(crate_name.to_string()).or_default().insert(uk.to_string());
                crate_all_units.entry(crate_name.to_string()).or_default().insert(uk.to_string());
                unit_to_readers.entry(uk.to_string()).or_default().push(j);
            }
            resolved_uks.push(uk_opt.map(str::to_string));
            let mut has_special = false;
            for fid in 0..r.files_count() {
                let f = r.get_file(fid);
                if f.contains("..") || f.contains("//") || f.contains("./") || f.contains("/.") || f.contains('\\') || f.ends_with('/') {
                    has_special = true;
                }
                let clean = f.strip_prefix("./").unwrap_or(f);
                // The search through all files takes a `.` at the start for a part of the path.
                let is_other = f.contains("..") || !f.starts_with("./") && (f.contains("/.") || f.contains("//") || f.ends_with('/'));
                if is_other {
                    dotted_files.entry(crate::paths::normalize_path(std::path::Path::new(clean)).to_string_lossy().into_owned()).or_default().push((j, fid));
                }
                let vec = file_to_readers.entry(clean.to_string()).or_default();
                if vec.last().is_none_or(|&(last_r, _)| last_r != j) {
                    vec.push((j, fid));
                }
            }
            reader_has_special_files.push(has_special);
            reader_has_backslashes.push((0..r.files_count()).any(|fid| r.get_file(fid).contains('\\')));
            let defs = r.definitions();
            let mut pos_entries: Vec<(u32, u32, u32)> = Vec::with_capacity(defs.len());
            for (idx, d) in defs.iter().enumerate() {
                let s = d.span();
                pos_entries.push((s.file_id(), s.start_line(), idx as u32));
            }
            pos_entries.sort_by_key(|&(fid, sl, _)| (fid, sl));
            defs_by_pos.push(pos_entries);
        }
        for (unit, held) in &same_as {
            let Some(held_by) = unit_to_readers.get(held).cloned().filter(|_| !unit_to_readers.contains_key(unit)) else { continue };
            for reader in held_by.iter().map(|&j| &readers[j]) {
                let krate = reader.crate_name().to_string();
                crate_defined_units.entry(krate.clone()).or_default().insert(unit.clone());
                crate_all_units.entry(krate.clone()).or_default().insert(unit.clone());
                if !reader.crate_version().is_empty() {
                    unit_to_version.insert((krate, unit.clone()), reader.crate_version().to_string());
                }
            }
            unit_to_readers.insert(unit.clone(), held_by);
        }
        for m in reader_extern_units {
            for (crate_name, uk) in m {
                crate_all_units.entry(crate_name.clone()).or_default().insert(uk.clone());
            }
        }
        let crate_version_counts = versions_by_crate.into_iter().map(|(k, v)| (k, v.len())).collect();
        Self {
            reader_fingerprints,
            crate_version_counts,
            unit_to_version,
            crate_defined_units,
            crate_all_units,
            unit_to_readers,
            crate_to_readers,
            file_to_readers,
            dotted_files,
            reader_has_special_files,
            reader_has_backslashes,
            defs_by_pos,
            assoc_ty_defs,
            field_variant_decl_refs,
            qualified_item_targets: Arc::new((0..readers.len()).map(|_| OnceLock::new()).collect()),
            resolved_uks,
            same_as,
            reachable_reader_bits: Arc::new(OnceLock::new()),
        }
    }

    #[inline]
    pub fn assoc_ty_defs<B: AsRef<[u8]>>(&self, reader_idx: usize, reader: &IndexReader<B>) -> &[u32] {
        let Some(cell) = self.assoc_ty_defs.get(reader_idx) else {
            return &[];
        };
        cell.get_or_init(|| Self::compute_assoc_ty_defs(reader))
    }

    #[inline]
    pub fn is_valid_for_readers<B: AsRef<[u8]>>(&self, readers: &[IndexReader<B>]) -> bool {
        self.reader_fingerprints.len() == readers.len() && self.reader_fingerprints.iter().zip(readers.iter()).all(|(&fp, r)| fp == reader_fingerprint(r))
    }

    #[inline]
    pub fn reader_has_special(&self, reader_idx: usize) -> bool {
        self.reader_has_special_files.get(reader_idx).copied().unwrap_or(true)
    }

    #[inline]
    pub fn readers_for_clean_file(&self, file_path: &str) -> Option<&[(usize, u32)]> {
        let clean = file_path.strip_prefix("./").unwrap_or(file_path);
        if !is_plain(clean) {
            return None;
        }
        Some(self.file_to_readers.get(clean).map(Vec::as_slice).unwrap_or(&[]))
    }

    #[inline]
    pub fn find_file_id_fast<B: AsRef<[u8]>>(&self, reader_idx: usize, reader: &IndexReader<B>, file_path: &str) -> Option<Option<u32>> {
        if self.reader_fingerprints.get(reader_idx).copied() != Some(reader_fingerprint(reader)) || *self.reader_has_backslashes.get(reader_idx)? {
            return None;
        }
        let clean = file_path.strip_prefix("./").unwrap_or(file_path);
        if !is_plain(clean) {
            return None;
        }
        let first_in = |files: &HashMap<String, Vec<(usize, u32)>>, name: &str| {
            let of_file = files.get(name)?;
            of_file.get(of_file.partition_point(|&(r, _)| r < reader_idx)).filter(|&&(r, _)| r == reader_idx).map(|&(_, fid)| fid)
        };
        let stored = first_in(&self.file_to_readers, clean);
        // Another spelling of the file can come first. The lexical reading of it has the separator of the system.
        let read = if cfg!(windows) { std::borrow::Cow::Owned(clean.replace('/', "\\")) } else { std::borrow::Cow::Borrowed(clean) };
        let dotted = if self.reader_has_special(reader_idx) { first_in(&self.dotted_files, &read) } else { None };
        Some(stored.into_iter().chain(dotted).min())
    }

    #[inline]
    pub fn matches_unit(&self, reader_idx: usize, ref_target_unit: &str, target_unit: &str, target_crate: &str, reader_extern_units: &[HashMap<String, String>]) -> bool {
        if ref_target_unit == target_unit {
            return true;
        }
        if !self.crate_all_units.get(target_crate).is_some_and(|units| units.contains(target_unit)) {
            return false;
        }
        let linked = reader_extern_units.get(reader_idx).and_then(|m| m.get(target_crate)).map(String::as_str);
        // A target built with extra required features names a build of the library the workspace does not hold;
        // its sidecar links the workspace's build instead, whose version stands for the reference's.
        let ref_unit = if self.unit_to_readers.contains_key(ref_target_unit) {
            ref_target_unit
        } else {
            match linked.filter(|l| self.crate_defined_units.get(target_crate).is_some_and(|u| u.contains(*l))) {
                Some(l) => l,
                None => ref_target_unit,
            }
        };
        if *self.crate_version_counts.get(target_crate).unwrap_or(&0) > 1 {
            let v1 = self.unit_to_version.get(&(target_crate.to_string(), target_unit.to_string()));
            let v2 = self.unit_to_version.get(&(target_crate.to_string(), ref_unit.to_string()));
            if v1.is_none() || v1 != v2 {
                return false;
            }
        }
        self.crate_defined_units.get(target_crate).is_some_and(|units| units.contains(ref_unit)) || linked == Some(ref_target_unit)
    }

    #[inline]
    pub fn crate_versions_count(&self, crate_name: &str) -> usize {
        *self.crate_version_counts.get(crate_name).unwrap_or(&0)
    }

    #[inline]
    pub fn is_unit_in_crate(&self, crate_name: &str, unit_key: &str) -> bool {
        self.crate_all_units.get(crate_name).is_some_and(|units| units.contains(unit_key))
    }

    #[inline]
    pub fn is_crate_defined_unit(&self, crate_name: &str, unit_key: &str) -> bool {
        self.crate_defined_units.get(crate_name).is_some_and(|units| units.contains(unit_key))
    }

    #[inline]
    pub fn readers_for_unit(&self, unit_key: &str) -> Option<&[usize]> {
        self.unit_to_readers.get(unit_key).map(Vec::as_slice)
    }

    #[inline]
    pub fn readers_for_crate(&self, crate_name: &str) -> Option<&[usize]> {
        self.crate_to_readers.get(crate_name).map(Vec::as_slice)
    }

    #[inline]
    pub fn defs_in_file_up_to(&self, reader_idx: usize, file_id: u32, max_line: u32) -> &[(u32, u32, u32)] {
        let Some(table) = self.defs_by_pos.get(reader_idx) else {
            return &[];
        };
        let lo = table.partition_point(|&(fid, _, _)| fid < file_id);
        let hi = table.partition_point(|&(fid, sl, _)| (fid, sl) <= (file_id, max_line));
        table.get(lo..hi).unwrap_or(&[])
    }
}

impl super::WorkspaceIndex {
    /// Looks up `file_path` in `self.readers[reader_idx]` using the O(1) precomputed table when valid.
    #[inline]
    pub(crate) fn reader_find_file_id(&self, reader_idx: usize, file_path: &str) -> Option<u32> {
        let reader = self.readers.get(reader_idx)?;
        if let Some(res) = self.unit_match.find_file_id_fast(reader_idx, reader, file_path) {
            return res;
        }
        reader.find_file_id(file_path)
    }

    /// Returns reader indices matching `crate_name` in ascending order using O(1) lookup when valid.
    #[inline]
    pub(crate) fn readers_for_crate_fast(&self, crate_name: &str) -> std::borrow::Cow<'_, [usize]> {
        if self.unit_match.is_valid_for_readers(&self.readers) {
            return std::borrow::Cow::Borrowed(self.unit_match.readers_for_crate(crate_name).unwrap_or(&[]));
        }
        std::borrow::Cow::Owned(self.readers.iter().enumerate().filter(|(_, r)| r.crate_name() == crate_name).map(|(i, _)| i).collect())
    }

    /// Returns reader indices matching `unit_key` in ascending order using O(1) lookup when valid.
    #[inline]
    pub(crate) fn readers_for_unit_fast(&self, unit_key: &str) -> std::borrow::Cow<'_, [usize]> {
        if self.unit_match.is_valid_for_readers(&self.readers) && self.unit_keys.len() == self.readers.len() {
            if let Some(indices) = self.unit_match.readers_for_unit(unit_key) {
                let held = self.unit_match.same_as.get(unit_key).map_or(unit_key, String::as_str);
                if indices.iter().all(|&j| self.unit_keys.get(j).and_then(|u| u.as_deref()) == Some(held)) {
                    return std::borrow::Cow::Borrowed(indices);
                }
            } else {
                return std::borrow::Cow::Borrowed(&[]);
            }
        }
        std::borrow::Cow::Owned(self.unit_keys.iter().enumerate().filter(|(_, u)| u.as_deref() == Some(unit_key)).map(|(i, _)| i).collect())
    }

    /// Finds the nearest preceding `Impl`, `AssocFn`, `AssocTy`, `AssocConst`, or `Trait`
    /// definition in `(reader_idx, file_id)` at or before `line` via binary search on `defs_by_pos`.
    pub fn find_enclosing_impl_or_trait_def(&self, reader_idx: usize, file_id: u32, line: u32) -> Option<&DefEntry> {
        let reader = self.readers.get(reader_idx)?;
        let defs = reader.definitions();
        let slice = self.unit_match.defs_in_file_up_to(reader_idx, file_id, line);
        for &(_, _, def_idx) in slice.iter().rev() {
            if let Some(d) = defs.get(def_idx as usize) {
                let k = DefKind::from(d.kind);
                if matches!(k, DefKind::Impl | DefKind::AssocFn | DefKind::AssocTy | DefKind::AssocConst | DefKind::Trait) {
                    return Some(d);
                }
            }
        }
        None
    }

    /// Finds a generic type parameter (`DefKind::TyParam`) in `(reader_idx, file_id)` matching `name`
    /// whose enclosing item span contains `(line, col)` via binary search on `defs_by_pos`.
    pub fn find_type_param_in_reader<'a>(&'a self, reader_idx: usize, file_id: u32, name: &str, line: u32, col: u32) -> Option<ResolvedDefinition<'a>> {
        let reader = self.readers.get(reader_idx)?;
        let defs = reader.definitions();
        let slice = self.unit_match.defs_in_file_up_to(reader_idx, file_id, u32::MAX);
        let mut best: Option<(&DefEntry, u64)> = None;
        for &(_, _, def_idx) in slice {
            let Some(def) = defs.get(def_idx as usize) else {
                continue;
            };
            if def.kind != DefKind::TyParam as u8 || reader.get_str(def.name_offset()) != name {
                continue;
            }
            if let Some(size) = reader.check_type_param_scope(file_id, def_idx, def, line, col) {
                if best.is_none_or(|(_, best_size)| size < best_size) {
                    best = Some((def, size));
                }
            }
        }
        best.map(|(def, _)| self.make_resolved_definition(reader_idx, def))
    }
}
