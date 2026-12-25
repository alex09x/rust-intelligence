/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in the bodies of macros: what each stands for in the code that a call makes. One name has several of them when the calls
//! make different things of it.

use super::{IndexWriter, RawReference};
use crate::format::{fnv1a_64, RefEntry, Written, FILE_OF_OTHER_CRATE};

/// Where a name in the body of a macro is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaceInMacro {
    /// Whether the macro, and with it the file of the place, is of another crate.
    pub is_of_other_crate: bool,
    /// Whether the body declares there what the name stands for.
    pub is_declaration: bool,
}

impl IndexWriter {
    /// Adds what the name at `r`, in the body of a macro, stands for. The file of another crate is to be absolute.
    pub fn add_name_in_macro(&mut self, r: RawReference, written: Written, place: PlaceInMacro) {
        let file_id = if place.is_of_other_crate { self.ref_ids.string(&r.file) | FILE_OF_OTHER_CRATE } else { self.ref_ids.file(&r.file) };
        let mut entry = self.reference_entry(file_id, &r, written);
        entry.set_in_macro(place.is_declaration);
        self.names_in_macros.push(entry);
    }

    /// Brings the names into the order in which the reader looks for them: by the hash of the target, then by place.
    pub(super) fn sort_names_in_macros(&mut self) {
        let mut names = std::mem::take(&mut self.names_in_macros);
        let span = |name: &RefEntry| (name.span.file_id, name.span.start_line, name.span.start_col);
        names.sort_by_cached_key(|name| (fnv1a_64(self.get_interned_str(name.target_path_offset)), name.target_path_offset, span(name)));
        self.names_in_macros = names;
    }
}
