/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Keep compact records while collecting. In v5, definitions and owners get
//! offsets first, then references and finally types, regardless of visit order.
use super::IndexWriter;
use crate::format::FILE_OF_OTHER_CRATE;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Ids {
    pub(super) files: HashMap<String, u32>,
    strings: HashMap<String, u32>,
    // A retry or a later write only translates newly appended records.
    resolved: usize,
    names_resolved: usize,
}

impl Ids {
    fn next(&self) -> u32 {
        (self.files.len() + self.strings.len() + 1) as u32
    }

    pub(super) fn file(&mut self, path: &str) -> u32 {
        if let Some(&id) = self.files.get(path) {
            return id;
        }
        let id = self.next();
        self.files.insert(path.to_owned(), id);
        id
    }

    pub(super) fn string(&mut self, s: &str) -> u32 {
        if s.is_empty() {
            return 0;
        }
        if let Some(&id) = self.strings.get(s) {
            return id;
        }
        let id = self.next();
        self.strings.insert(s.to_owned(), id);
        id
    }

    fn resolve(self, writer: &mut IndexWriter) -> Vec<u32> {
        // File IDs and strings share a first-use sequence, with zero reserved
        // for absent strings. Move each distinct string out of its map once.
        let mut ordered = vec![(String::new(), false); self.next() as usize];
        for (file, id) in self.files {
            ordered[id as usize] = (file, true);
        }
        for (s, id) in self.strings {
            ordered[id as usize] = (s, false);
        }
        ordered.into_iter().map(|(s, file)| if file { writer.get_or_insert_file(&s) } else { writer.intern_string(&s) }).collect()
    }
}

impl IndexWriter {
    /// Exact keys for deduplication during collection, valid until write_to.
    /// These are not offsets in the serialized index.
    pub fn reference_key(&mut self, file: &str, target: &str) -> (u32, u32) {
        (self.ref_ids.file(file), self.ref_ids.string(target))
    }

    pub(super) fn resolve_pending_ids(&mut self) {
        let (first, first_name) = (self.ref_ids.resolved, self.ref_ids.names_resolved);
        if first < self.references.len() || first_name < self.names_in_macros.len() {
            let offsets = std::mem::take(&mut self.ref_ids).resolve(self);
            for r in self.references[first..].iter_mut().chain(&mut self.names_in_macros[first_name..]) {
                let of_other = r.span.file_id & FILE_OF_OTHER_CRATE;
                r.span.file_id = offsets[(r.span.file_id & !FILE_OF_OTHER_CRATE) as usize] | of_other;
                r.target_path_offset = offsets[r.target_path_offset as usize];
                r.target_file_offset = offsets[r.target_file_offset as usize];
                r.target_unit_offset = offsets[r.target_unit_offset as usize];
            }
            (self.ref_ids.resolved, self.ref_ids.names_resolved) = (self.references.len(), self.names_in_macros.len());
        }
        let first = self.type_ids.resolved;
        if first < self.types.len() {
            let offsets = std::mem::take(&mut self.type_ids).resolve(self);
            for t in &mut self.types[first..] {
                t.span.file_id = offsets[t.span.file_id as usize];
                t.type_offset = offsets[t.type_offset as usize];
                t.owner_path_offset = offsets[t.owner_path_offset as usize];
            }
            self.type_ids.resolved = self.types.len();
        }
    }
}
