/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A run of `ridx index` that was stopped (Ctrl-C, a process that was killed) leaves a variant between two states. The units that the
//! builder was to compile are set aside, and those it did not come to have no index. On the fast path, the units behind an edited one
//! keep the places from before the edit. The next run compared the sources with the records, found nothing changed, and left it so. A
//! run notes in the variant what it is at, and the next one completes it.

use super::last_good::{pick_sidecars, set_aside};
use super::replace_file::write_replacing;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// The note, in the directory of the variant.
const NOTE: &str = "unfinished.json";

/// What a run that did not end was at.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Unfinished {
    /// Whether the builder was at work, or about to be. Only it can tell what is left.
    pub by_builder: bool,
    /// The units that the fast path had in hand, each by the name of its shard. A record of one can be of another text of a crate that it
    /// uses than the one the index has.
    pub units: Vec<String>,
}

/// The units of a variant that the fast path left half done.
pub(super) struct HalfDone(HashSet<String>);

impl HalfDone {
    pub(super) fn of(dir: &Path) -> Self {
        Self(Unfinished::of(dir).map(|left| left.units.into_iter().collect()).unwrap_or_default())
    }

    /// Whether `record` is of one. A unit has up to three records.
    pub(super) fn has(&self, record: &Value) -> bool {
        !self.0.is_empty() && record["object_path"].as_str().and_then(|shard| Path::new(shard).file_stem()?.to_str()).is_some_and(|unit| self.0.contains(unit))
    }
}

impl Unfinished {
    /// What the last run of the variant `dir` left undone.
    pub(crate) fn of(dir: &Path) -> Option<Self> {
        let bytes = fs::read(dir.join(NOTE)).ok()?;
        Some(serde_json::from_slice(&bytes).unwrap_or(Self { by_builder: true, units: Vec::new() }))
    }

    /// Notes that a run is at this in the variant `dir`.
    pub(crate) fn note(&self, dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = write_replacing(&dir.join(NOTE), &bytes);
        }
    }

    /// The builder starts on the variant `dir`. It compiles again what the fast path had in hand.
    pub(super) fn builder_starts(dir: &Path) {
        let half_done = HalfDone::of(dir);
        if !half_done.0.is_empty() {
            set_aside(dir, &pick_sidecars(dir, |record| half_done.has(record)));
        }
        Self { by_builder: true, units: Vec::new() }.note(dir);
    }
}

/// The run of the variant `dir` ended, and published its index.
pub(super) fn ended(dir: &Path) {
    let _ = fs::remove_file(dir.join(NOTE));
}
