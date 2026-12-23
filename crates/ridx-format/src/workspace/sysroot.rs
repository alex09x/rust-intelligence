/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Discovery and attachment of cached sysroot index shards (`core`, `alloc`, `std`).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::reader::IndexReader;

/// In the directory of a sysroot index: names its shards, one a line, and is written after them.
pub const PARTS: &str = "parts";

/// Whether the sysroot index in `dir` is there with each of its shards: a target without an operating system has no `std`.
pub fn is_whole(dir: &Path) -> bool {
    fs::read_to_string(dir.join(PARTS)).is_ok_and(|parts| !parts.is_empty() && parts.lines().all(|part| dir.join(part).is_file()))
}

/// Discovers cached sysroot shard paths (`core.ridx`, `alloc.ridx`, `std.ridx`) for a specific CAS key
/// inside the global cache directory `~/.cache/ridx/v3/sysroot/<cas_key>/`.
pub fn discover_sysroot_shards_for_key(cas_key: &str) -> Vec<PathBuf> {
    let base_cache = crate::resolve_cache_dir().join("sysroot");
    discover_sysroot_shards_for_key_in(&base_cache, cas_key)
}

/// Discovers cached sysroot shard paths for a specific CAS key inside a specified base cache path.
pub fn discover_sysroot_shards_for_key_in(base_cache: &Path, cas_key: &str) -> Vec<PathBuf> {
    let target_dir = base_cache.join(cas_key);
    if !target_dir.is_dir() {
        return Vec::new();
    }

    let mut shards = Vec::new();
    for cname in ["core", "alloc", "std"] {
        let p = target_dir.join(format!("{cname}.ridx"));
        if p.is_file() {
            shards.push(p);
        }
    }
    shards
}

impl super::WorkspaceIndex {
    /// Returns true if sysroot shards (`core`) are attached to the workspace.
    pub fn has_sysroot(&self) -> bool {
        self.readers.iter().any(|r| r.crate_name() == "core")
    }

    /// Resolves `kind` across attached shards (`core`, `alloc`, workspace), returning `(reader_idx, view)`.
    pub fn lang_item(&self, kind: crate::format::LangItemKind) -> Option<(usize, crate::ty_arena::LangItemView)> {
        for (idx, reader) in self.readers.iter().enumerate() {
            if reader.header().lang_items_count > 0 {
                if let Some(view) = reader.lang_item(kind) {
                    return Some((idx, view));
                }
            }
        }
        None
    }

    /// Attaches cached sysroot shards for the given `cas_key` to the workspace if not already present.
    pub fn attach_sysroot_shards_for_key(&mut self, cas_key: &str) {
        if self.push_sysroot_shards_for_key(cas_key) {
            self.rebuild_path_index();
        }
    }

    /// Adds the cached sysroot shards of `cas_key` as readers, without rebuilding the path index: for an open, which
    /// builds it once with every shard in (or not at all, for `stats_at`). Whether any shard was added.
    pub(crate) fn push_sysroot_shards_for_key(&mut self, cas_key: &str) -> bool {
        self.push_sysroot_shards_in(&crate::resolve_cache_dir().join("sysroot"), cas_key)
    }

    fn push_sysroot_shards_in(&mut self, base_cache: &Path, cas_key: &str) -> bool {
        if self.has_sysroot() {
            return false;
        }
        let shards = discover_sysroot_shards_for_key_in(base_cache, cas_key);
        // `core` is written last: without it the others are being made.
        if !shards.first().is_some_and(|first| first.ends_with("core.ridx")) {
            static LOGGED_ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !LOGGED_ONCE.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!("[ridx] Warning: no sysroot shards found for cas_key {:?} in cache", cas_key);
            }
            return false;
        }
        self.push_shard_paths(&shards);
        true
    }

    /// Attaches cached sysroot shards for the given `cas_key` located in `base_cache`.
    pub fn attach_sysroot_shards_for_key_in(&mut self, base_cache: &Path, cas_key: &str) {
        if self.push_sysroot_shards_in(base_cache, cas_key) {
            self.rebuild_path_index();
        }
    }

    pub fn attach_shard_paths(&mut self, shards: &[PathBuf]) {
        self.push_shard_paths(shards);
        self.rebuild_path_index();
    }

    /// Adds `shards` as readers and matches their units, leaving the path index as it is.
    fn push_shard_paths(&mut self, shards: &[PathBuf]) {
        for sys_path in shards {
            if let Ok(reader) = IndexReader::open(sys_path) {
                let mtime = crate::format::modified_of_opened(sys_path);
                let ukey = (!reader.unit_key().is_empty()).then(|| reader.unit_key().to_string());
                let gen = if !reader.generation().is_empty() { Some(reader.generation().to_string()) } else { None };
                self.readers.push(reader);
                self.paths.push(sys_path.clone());
                self.mtimes.push(mtime);
                self.source_roots.push(None);
                self.unit_keys.push(ukey);
                self.target_kinds.push(Some(super::TargetKind::Lib));
                self.reader_generations.push(gen);
                self.reader_dependencies.push(Vec::new());
                self.reader_extern_units.push(HashMap::new());
                self.reader_file_hashes.push(HashMap::new());
                self.reader_is_dependency.push(true);
                self.meta_paths.push(None);
                self.meta_mtimes.push(None);
            }
        }
        self.rebuild_unit_match();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IndexWriter;

    #[test]
    fn test_discover_and_attach_sysroot() {
        let temp_dir = std::env::temp_dir().join(format!("ridx_sysroot_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        let base_cache = temp_dir.join("sysroot");
        let sys_dir = base_cache.join("test_cas_key");
        fs::create_dir_all(&sys_dir).unwrap();

        for cname in ["core", "alloc", "std"] {
            let mut writer = IndexWriter::new(cname, "1.97.1");
            writer.set_unit_key(format!("{cname}-1.97.1"));
            let mut buf = Vec::new();
            writer.write_to(&mut std::io::Cursor::new(&mut buf)).unwrap();
            fs::write(sys_dir.join(format!("{cname}.ridx")), buf).unwrap();
        }

        let shards = discover_sysroot_shards_for_key_in(&base_cache, "test_cas_key");
        assert_eq!(shards.len(), 3, "must discover 3 sysroot shards");

        // Create a dummy project directory with a crate index
        let proj_dir = temp_dir.join("user_crate");
        fs::create_dir_all(&proj_dir).unwrap();
        let mut user_writer = IndexWriter::new("user_crate", "0.1.0");
        user_writer.set_unit_key("user_crate-0.1.0");
        let mut user_buf = Vec::new();
        user_writer.write_to(&mut std::io::Cursor::new(&mut user_buf)).unwrap();
        fs::write(proj_dir.join("user_crate.ridx"), user_buf).unwrap();

        let mut ws = super::super::WorkspaceIndex::open(&proj_dir).expect("open must succeed");
        assert_eq!(ws.readers.len(), 1);

        ws.attach_sysroot_shards_for_key_in(&base_cache, "test_cas_key");
        // Must contain user_crate + core + alloc + std
        assert_eq!(ws.readers.len(), 4);
        assert_eq!(ws.readers[0].crate_name(), "user_crate");
        assert_eq!(ws.readers[1].crate_name(), "core");
        assert_eq!(ws.readers[2].crate_name(), "alloc");
        assert_eq!(ws.readers[3].crate_name(), "std");

        // Calling attach again should be idempotent
        ws.attach_sysroot_shards_for_key_in(&base_cache, "test_cas_key");
        assert_eq!(ws.readers.len(), 4);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    /// A shard deleted alone was missed by nothing: the others were there.
    #[test]
    fn test_a_sysroot_index_is_there_with_each_of_its_shards() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| fs::write(dir.path().join(name), text).unwrap();
        write("core.ridx", "");
        assert!(!is_whole(dir.path()), "not written to the end");
        write(PARTS, "");
        assert!(!is_whole(dir.path()), "of nothing");
        write(PARTS, "core.ridx\nalloc.ridx\n");
        assert!(!is_whole(dir.path()), "one is gone");
        write("alloc.ridx", "");
        assert!(is_whole(dir.path()), "a target without `std`");
        assert!(!is_whole(&dir.path().join("none")));
    }

    /// Not every system notes when a file was read, and one not read for long is deleted from the shared cache.
    #[test]
    fn test_an_open_index_uses_the_files_it_has_from_the_shared_cache() {
        let dir = tempfile::tempdir().unwrap();
        let write = |file: &Path, name: &str| {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let mut writer = IndexWriter::new(name, "1.0.0");
            writer.set_unit_key(name);
            writer.write_to(&mut fs::File::create(file).unwrap()).unwrap();
        };
        let (cache, ws) = (dir.path().join("cache"), dir.path().join("ws"));
        let of_dep = crate::format::cache_object_path(&cache, "dep");
        let of_core = cache.join("sysroot/k/core.ridx");
        write(&ws.join("app.ridx"), "app");
        write(&of_dep, "dep");
        write(&of_core, "core");
        const DAY: u64 = 24 * 60 * 60;
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * DAY);
        let not_used = |file: &Path| fs::File::options().write(true).open(file).unwrap().set_times(fs::FileTimes::new().set_accessed(long_ago).set_modified(long_ago)).unwrap();
        let is_used = |file: &Path| {
            let of_file = fs::metadata(file).unwrap();
            assert!(of_file.modified().unwrap().elapsed().unwrap().as_secs() > 39 * DAY, "{file:?}");
            of_file.accessed().unwrap().elapsed().unwrap().as_secs() < DAY
        };
        // The system may note an open, and does not note this.
        not_used(&of_dep);
        assert!(!is_used(&of_dep));
        assert_eq!(crate::format::modified_of_opened(&of_dep), fs::metadata(&of_dep).unwrap().modified().ok());
        assert!(is_used(&of_dep));
        [&of_dep, &of_core].into_iter().for_each(|file| not_used(file));
        let manifest = serde_json::json!({
            "version": "2.0", "format_version": crate::CURRENT_FORMAT_VERSION, "extractor_version": crate::EXTRACTOR_VERSION, "generation": 1,
            "active_variant_id": "", "variant_dir": "", "profile": "dev",
            "dependency_shards": [{"name": "dep", "version": "1.0.0", "unit_key": "dep", "object_path": of_dep, "is_dependency": true}],
        });
        fs::write(ws.join("variant_manifest.json"), manifest.to_string()).unwrap();

        let mut index = super::super::WorkspaceIndex::open_with_cache_dir(&ws, &cache).unwrap();
        index.attach_sysroot_shards_for_key_in(&cache.join("sysroot"), "k");
        assert_eq!(index.readers.len(), 3);
        assert!(is_used(&of_dep) && is_used(&of_core));
    }

    /// An open adds the sysroot shards without building the path index, which it builds once after, or not at all for
    /// `stats_at`; attaching them to an open index builds it again (review of PR #28).
    #[test]
    fn test_pushing_sysroot_shards_leaves_the_path_index_to_the_open() {
        let temp_dir = std::env::temp_dir().join(format!("ridx_sysroot_push_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        let base_cache = temp_dir.join("sysroot");
        fs::create_dir_all(base_cache.join("k")).unwrap();
        let mut writer = IndexWriter::new("core", "1.97.1");
        writer.set_unit_key("core-1.97.1");
        let mut buf = Vec::new();
        writer.write_to(&mut std::io::Cursor::new(&mut buf)).unwrap();
        fs::write(base_cache.join("k/core.ridx"), buf).unwrap();
        let proj_dir = temp_dir.join("user_crate");
        fs::create_dir_all(&proj_dir).unwrap();
        let mut user_buf = Vec::new();
        IndexWriter::new("user_crate", "0.1.0").write_to(&mut std::io::Cursor::new(&mut user_buf)).unwrap();
        fs::write(proj_dir.join("user_crate.ridx"), user_buf).unwrap();

        let mut ws = super::super::WorkspaceIndex::open(&proj_dir).unwrap();
        let generation = ws.generation;
        assert!(ws.push_sysroot_shards_in(&base_cache, "k"));
        assert!(ws.has_sysroot());
        assert_eq!(ws.generation, generation, "no path index built");
        assert!(!ws.push_sysroot_shards_in(&base_cache, "k"), "already there");
        let mut before = super::super::WorkspaceIndex::open(&proj_dir).unwrap();
        fs::create_dir_all(base_cache.join("being-made")).unwrap();
        fs::copy(base_cache.join("k/core.ridx"), base_cache.join("being-made/std.ridx")).unwrap();
        for not_there in ["missing", "being-made"] {
            assert!(!before.push_sysroot_shards_in(&base_cache, not_there), "{not_there}");
        }
        assert_eq!(before.readers.len(), 1);

        let mut attached = super::super::WorkspaceIndex::open(&proj_dir).unwrap();
        attached.attach_sysroot_shards_for_key_in(&base_cache, "k");
        assert_eq!(attached.generation, generation + 1, "attaching to an open index builds its path index again");
        let _ = fs::remove_dir_all(&temp_dir);
    }
}
