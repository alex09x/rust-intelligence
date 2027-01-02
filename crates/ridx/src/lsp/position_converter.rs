/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The texts of files that are not open, for the places in them.

use super::editing::alias_names::ParsedText;
use super::editing::shorthand::Shorthands;
use super::in_threads::in_threads;
use super::index_view::TextCrates;
use crate::overlay::imports::ChangedImports;
use crate::overlay::{has_no_file, LineMap};
use ridx_format::{is_source_of, WorkspaceIndex};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::SystemTime;

/// A file that has another text now than the one that was indexed.
pub(crate) struct Moved {
    pub indexed: String,
    pub now: String,
    /// From the lines of `indexed` to those of `now`.
    pub lines: LineMap,
    /// Whether the index does not have the file. Both texts are the one of now then.
    pub is_unindexed: bool,
    /// The crates that are known by their texts alone, when this is a file of one.
    pub by_text: Option<Arc<TextCrates>>,
    /// Whether names on the lines that stayed can be something else than the index has.
    is_unsure: bool,
    parsed: Mutex<Weak<ParsedText>>,
    shorthands: OnceLock<Shorthands>,
    imports: OnceLock<Option<ChangedImports>>,
}

impl Moved {
    pub fn new(indexed: String, now: String) -> Self {
        Self {
            lines: LineMap::new(&indexed, &now),
            indexed,
            now,
            is_unindexed: false,
            by_text: None,
            is_unsure: false,
            parsed: Mutex::default(),
            shorthands: OnceLock::new(),
            imports: OnceLock::new(),
        }
    }

    /// A file that the index does not have, with the text `now`.
    pub fn unindexed(now: String) -> Self {
        Self { is_unindexed: true, ..Self::new(now.clone(), now) }
    }

    /// The same, as a file of one of the crates `of`.
    pub fn with_texts(self, of: Arc<TextCrates>) -> Self {
        Self { by_text: Some(of), ..self }
    }

    /// The same, where `is_unsure` tells whether names on the lines that stayed can be something else than the index has.
    pub fn with_unsure(self, is_unsure: bool) -> Self {
        Self { is_unsure, ..self }
    }

    /// Whether the text of now is to tell first what the names on `line` are, and the index where that does not.
    pub fn is_read_anew(&self, line: u32) -> bool {
        self.is_unsure || self.is_new(line)
    }

    /// `now`, the text of `file`, parsed. It is the same one while somebody has it, and not kept longer: a tree takes many times the memory of its text.
    pub(in crate::lsp) fn parsed(&self, file: &str) -> Arc<ParsedText> {
        let mut known = self.parsed.lock().unwrap_or_else(|e| e.into_inner());
        known.upgrade().unwrap_or_else(|| {
            let parsed = Arc::new(ParsedText::new(file, &self.now));
            *known = Arc::downgrade(&parsed);
            parsed
        })
    }

    /// The names of `now` that are a field and its value at once.
    pub(in crate::lsp) fn shorthands(&self) -> &Shorthands {
        self.shorthands.get_or_init(|| Shorthands::of(&self.now))
    }

    /// What `now` brings into scope otherwise.
    pub fn changed_imports(&self) -> Option<&ChangedImports> {
        self.imports.get_or_init(|| if self.is_same() { None } else { ChangedImports::between(Some(&self.indexed), &self.now) }).as_ref()
    }

    pub fn is_same(&self) -> bool {
        self.indexed == self.now
    }
}

/// What a file has on disk, next to its index.
#[derive(Clone)]
pub(crate) enum OnDisk {
    /// The text that was indexed, or a file whose text no index records.
    Indexed,
    Moved(Arc<Moved>),
    /// Another text than the one that was indexed, which ridx did not keep.
    Unknown,
}

/// The hashes of the texts of files that an index has, or that it has none of a file.
type Recorded = HashMap<String, Option<u64>>;

/// The time and length of a file, and the hash that the index has of its text.
type Stamp = (SystemTime, u64, u64);

/// Request-scoped line and position converter.
///
/// Converts between 1-based character/column coordinates and LSP 0-based UTF-16 code units.
/// Caches read lines per file on-demand during the lifetime of a single request to avoid
/// repeated full-file disk reads when formatting high-fanout reference/symbol responses,
/// and drops all buffers when the request completes to maintain near-zero resident memory.
#[derive(Default)]
pub struct PositionConverter {
    pub(crate) cache: HashMap<String, Arc<(String, Vec<usize>)>>,
    canon_to_key: HashMap<std::path::PathBuf, String>,
    on_disk: HashMap<String, (Stamp, OnDisk)>,
    /// The hashes that a workspace has of the texts of files, by its folder, with the number and the generation of the index. To find that it has none of
    /// a file of a library takes a millisecond.
    recorded: HashMap<PathBuf, ((u64, u64), Recorded)>,
    /// The files that were read.
    read: BTreeSet<String>,
}

fn with_line_starts(text: String) -> Arc<(String, Vec<usize>)> {
    let mut starts = Vec::with_capacity(text.len() / 32 + 16);
    starts.push(0);
    starts.extend(text.bytes().enumerate().filter(|&(_, byte)| byte == b'\n').map(|(at, _)| at + 1));
    Arc::new((text, starts))
}

impl PositionConverter {
    pub fn new() -> Self {
        Self::default()
    }

    /// One that has these texts, by the names of their files.
    pub(crate) fn with_texts(texts: impl Iterator<Item = (String, String)>) -> Self {
        let mut all = Self::default();
        for (file, text) in texts {
            all.canon_to_key.insert(ridx_format::canonicalize_cached(std::path::Path::new(&file)), file.clone());
            all.cache.insert(file, with_line_starts(text));
        }
        all
    }

    /// Another one with the same texts.
    pub(crate) fn with_same_texts(&self) -> Self {
        Self { cache: self.cache.clone(), canon_to_key: self.canon_to_key.clone(), ..Self::default() }
    }

    /// The hash that `ws` has of the text of `file`.
    pub(crate) fn recorded(&mut self, ws: &WorkspaceIndex, file: &str) -> Option<u64> {
        let (root, id) = (ws.workspace_root().unwrap_or(Path::new("")), (ws.instance_id(), ws.generation()));
        if self.recorded.get(root).is_none_or(|(of, _)| *of != id) {
            self.recorded.insert(root.to_path_buf(), (id, HashMap::new()));
        }
        let (_, known) = self.recorded.get_mut(root)?;
        known.get(file).copied().unwrap_or_else(|| {
            let found = ws.source_hash_for_file(file);
            known.insert(file.to_string(), found);
            found
        })
    }

    /// What `file` has on disk now, next to the text that `ws` was made from.
    pub(crate) fn on_disk(&mut self, ws: &WorkspaceIndex, file: &str) -> OnDisk {
        let Some(recorded) = self.recorded(ws, file) else {
            // No index tells of a change in it.
            let stamp = std::fs::metadata(file).ok().map(|meta| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), 0));
            if self.cache.contains_key(file) && self.on_disk.get(file).map(|(known, _)| *known) != stamp {
                self.invalidate(file);
            }
            self.on_disk.extend(stamp.map(|stamp| (file.to_string(), (stamp, OnDisk::Indexed))));
            return OnDisk::Indexed;
        };
        self.on_disk_beside(ws, file, recorded)
    }

    /// The same, where the hash is known that the index has of `file`.
    pub(crate) fn on_disk_beside(&mut self, ws: &WorkspaceIndex, file: &str, recorded: u64) -> OnDisk {
        let meta = match std::fs::metadata(file) {
            meta if has_no_file(&meta) => None,
            Ok(meta) => Some(meta),
            // It is there, and cannot be read now.
            Err(_) => return OnDisk::Indexed,
        };
        // One that is gone has no text.
        let stamp = meta.as_ref().map_or((SystemTime::UNIX_EPOCH, u64::MAX, recorded), |meta| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), recorded));
        if let Some((_, known)) = self.on_disk.get(file).filter(|(known, _)| *known == stamp) {
            return known.clone();
        }
        if meta.is_none() {
            self.invalidate(file);
            // Without the text that was indexed too: no place in it is anywhere now.
            let indexed = ws.source_snapshot(Some(std::path::Path::new(file)), recorded).unwrap_or_default();
            let gone = OnDisk::Moved(Arc::new(Moved::new(indexed, String::new())));
            self.on_disk.insert(file.to_string(), (stamp, gone.clone()));
            return gone;
        }
        let Ok(text) = std::fs::read(file) else { return OnDisk::Indexed };
        if self.cache.get(file).is_some_and(|known| known.0.as_bytes() != text) {
            self.invalidate(file);
        }
        let now = if is_source_of(recorded, &text) {
            OnDisk::Indexed
        } else {
            let snapshot = ws.source_snapshot(Some(std::path::Path::new(file)), recorded);
            snapshot.map_or(OnDisk::Unknown, |indexed| OnDisk::Moved(Arc::new(Moved::new(indexed, String::from_utf8_lossy(&text).into_owned()))))
        };
        self.on_disk.insert(file.to_string(), (stamp, now.clone()));
        now
    }

    /// Those of `files`, each with the hash that the index has of it, that do not have the text which was indexed. One that is known to have it by the
    /// time and the length is not read.
    pub(crate) fn not_as_indexed<'f>(&mut self, files: &'f [(String, u64)]) -> Vec<&'f (String, u64)> {
        let (cache, on_disk) = (&self.cache, &self.on_disk);
        // The stamp of one that has it, and whether that is new.
        let looks = in_threads(files, |(file, recorded)| {
            let meta = std::fs::metadata(file).ok()?;
            let stamp = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), *recorded);
            match on_disk.get(file).filter(|(known, _)| *known == stamp) {
                Some((_, known)) => matches!(known, OnDisk::Indexed).then_some((stamp, false)),
                // What was read of it before can be another text.
                None if cache.contains_key(file) => None,
                None => is_source_of(*recorded, &std::fs::read(file).ok()?).then_some((stamp, true)),
            }
        });
        let mut others = Vec::new();
        for (source, look) in files.iter().zip(looks) {
            match look {
                Some((stamp, true)) => _ = self.on_disk.insert(source.0.clone(), (stamp, OnDisk::Indexed)),
                Some(_) => {}
                None => others.push(source),
            }
        }
        others
    }

    /// The text of `file`, which is not open.
    pub fn text_of(&mut self, file: &str) -> Option<String> {
        self.read.insert(file.to_string());
        let canon = ridx_format::canonicalize_cached(std::path::Path::new(file));
        let known = self.cache.get(file).or_else(|| self.cache.get(self.canon_to_key.get(&canon)?));
        known.map(|known| known.0.clone()).or_else(|| std::fs::read_to_string(file).ok())
    }

    /// What `answer` gives, with the files that it read here.
    pub(crate) fn reads<T>(&mut self, answer: impl FnOnce(&mut Self) -> T) -> (T, BTreeSet<String>) {
        let earlier = std::mem::take(&mut self.read);
        let found = answer(self);
        let read = self.read.clone();
        self.read.extend(earlier);
        (found, read)
    }

    pub fn invalidate(&mut self, file: &str) {
        self.cache.remove(file);
        self.on_disk.remove(file);
        let canon = ridx_format::canonicalize_cached(std::path::Path::new(file));
        if let Some(orig) = self.canon_to_key.remove(&canon) {
            self.cache.remove(&orig);
        }
    }

    /// Drops the texts. That a file has the text which was indexed is known by its time, and stays: the next question would read all files again.
    pub fn clear(&mut self) {
        self.cache.clear();
        self.canon_to_key.clear();
        self.on_disk.retain(|_, (_, known)| matches!(known, OnDisk::Indexed));
    }

    pub fn get_line(&mut self, file: &str, line_1based: u32) -> Option<&str> {
        if !self.read.contains(file) {
            self.read.insert(file.to_string());
        }
        let resolved: std::borrow::Cow<'_, str> = if self.cache.contains_key(file) {
            std::borrow::Cow::Borrowed(file)
        } else {
            let canon = ridx_format::canonicalize_cached(std::path::Path::new(file));
            if let Some(existing) = self.canon_to_key.get(&canon) {
                std::borrow::Cow::Owned(existing.clone())
            } else {
                if self.cache.len() >= 2048 {
                    self.clear();
                }
                let text = std::fs::read_to_string(file).ok()?;
                self.cache.insert(file.to_string(), with_line_starts(text));
                self.canon_to_key.insert(canon, file.to_string());
                std::borrow::Cow::Borrowed(file)
            }
        };

        let (content, line_starts) = &**self.cache.get(resolved.as_ref())?;
        let line_idx = line_1based.saturating_sub(1) as usize;
        if line_idx >= line_starts.len() || content.is_empty() {
            None
        } else {
            let start = line_starts[line_idx];
            let end = if line_idx + 1 < line_starts.len() { line_starts[line_idx + 1] } else { content.len() };
            let slice = &content[start..end];
            Some(slice.trim_end_matches(['\r', '\n']))
        }
    }

    /// Converts 1-based char column (1-indexed code points) to LSP 0-based character (UTF-16 code units).
    pub fn char_col_to_utf16_col(&mut self, file: &str, line_1based: u32, char_col_1based: u32) -> u32 {
        if char_col_1based <= 1 {
            return 0;
        }
        if let Some(line) = self.get_line(file, line_1based) {
            if line.is_ascii() {
                return char_col_1based.saturating_sub(1);
            }
            let mut utf16_count = 0u32;
            for (char_idx, ch) in line.chars().enumerate() {
                if (char_idx as u32) + 1 >= char_col_1based {
                    break;
                }
                utf16_count += ch.len_utf16() as u32;
            }
            utf16_count
        } else {
            char_col_1based.saturating_sub(1)
        }
    }

    /// Converts LSP 0-based character (UTF-16 code units) to 1-based char column (1-indexed code points).
    pub fn utf16_col_to_char_col(&mut self, file: &str, line_1based: u32, utf16_col_0based: u32) -> u32 {
        if utf16_col_0based == 0 {
            return 1;
        }
        if let Some(line) = self.get_line(file, line_1based) {
            if line.is_ascii() {
                return utf16_col_0based + 1;
            }
            let mut current_utf16 = 0u32;
            for (char_idx, ch) in line.chars().enumerate() {
                if current_utf16 >= utf16_col_0based {
                    return (char_idx as u32) + 1;
                }
                current_utf16 += ch.len_utf16() as u32;
            }
            (line.chars().count() as u32) + 1
        } else {
            utf16_col_0based + 1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_shared_while_it_is_needed_and_not_kept() {
        let moved = Moved::new("fn one() {}\n".to_string(), "fn two() {}\n".to_string());
        let first = moved.parsed("lib.rs");
        assert!(Arc::ptr_eq(&first, &moved.parsed("lib.rs")));
        assert_eq!(first.tree().src, "fn two() {}\n");
        let kept = Arc::downgrade(&first);
        drop(first);
        assert!(kept.upgrade().is_none());
        assert_eq!(moved.parsed("lib.rs").tree().src, "fn two() {}\n");
    }
}
