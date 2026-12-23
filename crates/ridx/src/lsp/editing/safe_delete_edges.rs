/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Every edge the compiler recorded to a definition, read from the shards as stored: a macro's expansion, an impl
//! header, whatever navigation leaves out (review of 4009c2c4: `call!()` expanding to `helper()` kept `helper`).

use super::safe_delete_fresh::resolve;
use ridx_format::{canonicalize_best_effort, RefEntry, WorkspaceIndex};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Where a use is: its file and the compiler's 1-based lines and character columns.
pub(crate) struct Edge {
    pub path: PathBuf,
    pub start: (u32, u32),
    pub end: (u32, u32),
}

/// The edges of every shard to the definition at the compiler's `line` and `col` of `file` (canonical): by that place,
/// or by `target_path`, written as the shards of other crates write it ([`WorkspaceIndex::full_path`]), where the
/// reference records no target file of its own (a recorded one elsewhere is another definition of the same path, another
/// version or unit: review of b0b16e39). `Err` when a matching edge's use cannot be placed: a known use is no absence
/// of uses.
pub(crate) fn raw_edges(ws: &WorkspaceIndex, file: &Path, line: u32, col: u32, target_path: &str) -> Result<Vec<Edge>, ()> {
    let readers = ws.readers();
    let mut units: HashMap<&str, usize> = HashMap::new();
    for (idx, r) in readers.iter().enumerate() {
        units.entry(r.unit_key()).or_insert(idx);
    }
    let place = |idx: usize, raw: &str| resolve(ws, idx, raw).map(|p| canonicalize_best_effort(&p));
    // The definition of an edge that records no file, looked up in the unit the edge names, or in the referring one when
    // it names none: by its id, or by its path where no id is recorded (a foreign reference: review of 61e7c131).
    let is_elsewhere = |unit: usize, e: &RefEntry| {
        let r = &readers[unit];
        let def = if e.target_def_id() == u32::MAX {
            let path = r.recorded(target_path);
            let mut by_path = r.definitions().iter().filter(|d| r.get_str(d.path_offset()) == path);
            by_path.next().filter(|_| by_path.next().is_none())
        } else {
            r.definitions().iter().find(|d| d.def_id() == e.target_def_id())
        };
        def.and_then(|d| place(unit, r.get_file(d.span().file_id()))).is_some_and(|p| p != file)
    };
    let mut out = Vec::new();
    for (idx, r) in readers.iter().enumerate() {
        // The units and files the edges of this shard name, and whether that is `file`.
        let mut is_file: HashMap<(u32, u32), bool> = HashMap::new();
        for e in r.references() {
            let has_file = e.target_file_offset() != 0;
            // An index holds millions of edges and nearly all lead elsewhere: two numbers tell that.
            if has_file && (e.target_line(), e.target_col()) != (line, col) {
                continue;
            }
            // A relative target file is the target unit's, not the referrer's (review of 6b91c9eb: two crates' src/lib.rs);
            // with no unit recorded, any reader's root that places it at this file does; a unit recorded but not loaded
            // is another unit's, never one of these (review of 4d025d17).
            let target_unit = r.get_str(e.target_unit_offset());
            let named = units.get(target_unit).copied().filter(|_| !target_unit.is_empty());
            let matches = if has_file {
                *is_file.entry((e.target_unit_offset(), e.target_file_offset())).or_insert_with(|| {
                    let is_at = |unit: usize| place(unit, r.get_str(e.target_file_offset())).is_some_and(|p| p == file);
                    named.map_or_else(|| target_unit.is_empty() && (0..readers.len()).any(is_at), is_at)
                })
            } else {
                // No file: the path names it, unless the recorded unit's own definition of that id is known to be in
                // another file (review of 6b91c9eb); which reader a file routes to is no evidence of who defines in it
                // (review of 4d025d17).
                let owner = named.or(target_unit.is_empty().then_some(idx));
                ws.complete_path(Some(idx), r.get_str(e.target_path_offset())) == target_path && !owner.is_some_and(|unit| is_elsewhere(unit, e))
            };
            if matches {
                let span = e.span();
                let path = resolve(ws, idx, r.get_file(span.file_id())).ok_or(())?;
                out.push(Edge { path, start: (span.start_line(), span.start_col()), end: (span.end_line(), span.end_col()) });
            }
        }
    }
    Ok(out)
}
