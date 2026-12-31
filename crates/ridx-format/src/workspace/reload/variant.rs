/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::manifest::VariantManifest;
use super::super::unit_match::same_as;
use super::super::{DependencyShardInfo, WorkspaceIndex};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

impl WorkspaceIndex {
    /// Loads what the manifest names now when that is another variant, or has more dependencies than were there: a target behind
    /// features can need one that did not compile before.
    pub(super) fn reload_active_variant_if_switched(&mut self, cache_dir: PathBuf) -> io::Result<bool> {
        if self.manifest_path.is_none() {
            self.manifest_path = self.root_dir.as_ref().map(|dir| dir.join("ridx_manifest.json")).filter(|manifest| manifest.is_file());
        }
        let Some(mf) = self.manifest_path.clone() else { return Ok(false) };
        let meta = fs::metadata(&mf).ok();
        let (mtime, len) = (meta.as_ref().and_then(|m| m.modified().ok()), meta.as_ref().map(|m| m.len()));
        #[cfg(unix)]
        let ino = meta.as_ref().map(std::os::unix::fs::MetadataExt::ino);
        #[cfg(not(unix))]
        let ino: Option<u64> = None;
        let Ok(content) = fs::read(&mf) else { return Ok(false) };
        let hash = Some(crate::format::normalized_source_hash(&content));
        if mtime == self.manifest_mtime && len == self.manifest_len && (self.manifest_ino.is_none() || ino == self.manifest_ino) && hash == self.manifest_hash {
            return Ok(false);
        }
        (self.manifest_mtime, self.manifest_len, self.manifest_ino, self.manifest_hash) = (mtime, len, ino, hash);
        let Ok(manifest) = serde_json::from_slice::<VariantManifest>(&content) else { return Ok(false) };
        self.manifest_generation = Some(manifest.generation);
        let refused = |why: String| Err(io::Error::new(io::ErrorKind::InvalidData, why));
        if !crate::format::is_readable_format_version(manifest.format_version) {
            let current = crate::format::CURRENT_FORMAT_VERSION;
            return refused(format!("Format version mismatch in reloaded manifest {mf:?}: format_version {} != current {current}", manifest.format_version));
        }
        if manifest.extractor_version.as_deref() != Some(crate::format::EXTRACTOR_VERSION) {
            let (theirs, current) = (&manifest.extractor_version, crate::format::EXTRACTOR_VERSION);
            return refused(format!("Extractor version mismatch in reloaded manifest {mf:?}: extractor_version {theirs:?} != current {current:?}"));
        }

        let base_dir = mf.parent().unwrap_or_else(|| Path::new("."));
        if Some(&manifest.active_variant_id) == self.active_variant_id.as_ref() {
            if !self.lacks_one_of(&manifest.dependency_shards, &cache_dir) {
                self.dependency_reuse = super::super::DependencyReuse::of(&manifest.dependency_shards);
                self.not_indexed = manifest.not_indexed;
                return Ok(false);
            }
        } else {
            let expected = format!("variants/{}", manifest.active_variant_id);
            if manifest.active_variant_id.is_empty() || manifest.variant_dir.trim() != expected || !base_dir.join(&expected).is_dir() {
                return Ok(false);
            }
        }
        let Ok(opened) = Self::open_with_cache_dir(base_dir, cache_dir) else {
            // The next call tries again.
            (self.manifest_mtime, self.manifest_hash) = (None, None);
            return Ok(false);
        };
        *self = Self { instance_id: self.instance_id, generation: self.generation.wrapping_add(1), ..opened };
        // The shards of the standard library have no source root, and no file of the workspace is of one.
        for idx in (0..self.readers.len()).filter(|&idx| !self.reader_is_dependency[idx] || self.source_roots[idx].is_some()).collect::<Vec<_>>() {
            self.record_reloaded_reader_files(idx);
        }
        Ok(true)
    }

    /// Whether one of `dependencies` is there and was not when this index was loaded, or stands for other builds of its crate now.
    fn lacks_one_of(&self, dependencies: &[DependencyShardInfo], cache_dir: &Path) -> bool {
        let known: HashSet<&str> = self.unit_keys.iter().flatten().map(String::as_str).collect();
        let is_there = |of: &DependencyShardInfo| Path::new(&of.object_path).is_file() || crate::format::cache_object_path(cache_dir, &of.unit_key).is_file();
        let is_new = |of: &DependencyShardInfo| !known.contains(of.unit_key.as_str()) && is_there(of);
        dependencies.iter().any(is_new) || same_as(dependencies) != self.unit_match.same_as
    }
}
