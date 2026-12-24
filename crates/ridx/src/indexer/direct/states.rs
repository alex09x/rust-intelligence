/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the units of a run can be compiled against. rustc refuses a library compiled against another build of a crate than
//! the one beside it, so each unit's metadata is held against the metadata of the units it depends on: all of them have to
//! be older. A unit with errors writes none, and those that depend on it have its last.

use super::args::recorded_out_dir;
use super::cutoff::UnitEntry;
use super::libraries::{file_stem, is_lib};
use super::unit_interface::sources_digest;
use super::views::{Metadata, Records, UnitView};
use crate::indexer::extra_libraries;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// How the last compile of a unit ended.
#[derive(Debug, Clone, Copy, Default)]
struct State {
    /// Its number in the count of compiles.
    built: u64,
    metadata: Option<Metadata>,
    /// Whether it stopped on errors: the metadata, if any, is of a text before.
    is_broken: bool,
}

/// The units of an index as a run finds them, and as its compiles leave them.
#[derive(Debug)]
pub(crate) struct States {
    /// Every unit each unit depends on, directly or not, dependencies first.
    upstream: HashMap<String, Vec<String>>,
    /// The sources of each unit's dependencies as its shard references them. A unit has none when they are not known.
    pub(super) seen: HashMap<String, HashMap<String, u64>>,
    /// The variant whose index a unit keeps, of those that could not be compiled for this one.
    pub(super) kept_from: HashMap<String, String>,
    /// The files of the libraries (`file_stem`).
    files: HashMap<String, String>,
    states: Mutex<HashMap<String, State>>,
    compiles: AtomicU64,
}

impl States {
    /// Those of `units` by what `records` say of them. `direct_deps` is where a run without the builder puts the metadata.
    pub(crate) fn read(units: &HashMap<String, UnitEntry>, upstream: HashMap<String, Vec<String>>, records: &Records, direct_deps: &Path) -> Self {
        let (mut seen, mut kept_from, mut files, mut states) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        for (unit, (name, args, _, own, sidecar)) in units {
            let recorded = records.read(unit, sidecar);
            let state = match (recorded.kept_from, recorded.view) {
                (Some(variant), _) => {
                    kept_from.insert(unit.clone(), variant);
                    State::default()
                }
                (None, Some(view)) => {
                    seen.insert(unit.clone(), view.deps);
                    State { built: view.built, metadata: view.metadata, is_broken: recorded.has_errors }
                }
                // Compiled here by a run that was stopped before it recorded what it left, it is compiled again. So is a
                // library beside the index: the builder may have compiled it for another variant since.
                (None, None) => {
                    let by_builder = recorded_out_dir(args) != Some(direct_deps) && !extra_libraries::is_one(sidecar);
                    let metadata = (by_builder && !recorded.has_errors).then(|| Metadata { made: 0, sources: sources_digest(own), here: false, is_behind: false });
                    State { built: 0, metadata, is_broken: recorded.has_errors }
                }
            };
            if is_lib(args) {
                files.insert(unit.clone(), file_stem(name, args));
            }
            states.insert(unit.clone(), state);
        }
        let last = states.values().map(|state| state.metadata.map_or(0, |m| m.made).max(state.built)).max().unwrap_or(0);
        Self { upstream, seen, kept_from, files, states: Mutex::new(states), compiles: AtomicU64::new(last + 1) }
    }

    fn of(&self, unit: &str) -> State {
        self.states.lock().unwrap().get(unit).copied().unwrap_or_default()
    }

    /// Every unit `unit` depends on, dependencies first.
    pub(super) fn upstream(&self, unit: &str) -> &[String] {
        self.upstream.get(unit).map(Vec::as_slice).unwrap_or_default()
    }

    pub(super) fn metadata(&self, unit: &str) -> Option<Metadata> {
        self.of(unit).metadata
    }

    pub(super) fn is_broken(&self, unit: &str) -> bool {
        self.of(unit).is_broken
    }

    /// A unit with errors that `unit` depends on.
    pub(super) fn broken_upstream(&self, unit: &str) -> Option<&str> {
        self.upstream(unit).iter().map(String::as_str).find(|dep| self.is_broken(dep))
    }

    /// Whether a unit that depends on `unit` waits for a compile of it: its metadata is of a text before, or one of its own
    /// dependencies has newer metadata. One with errors has them still, or its turn in this run comes before that of its
    /// dependents.
    pub(super) fn needs_compile(&self, unit: &str) -> bool {
        let state = self.of(unit);
        let is_newer = |dep: &String| self.metadata(dep).is_some_and(|m| m.made > state.built);
        !state.is_broken && !self.kept_from.contains_key(unit) && (state.metadata.is_none_or(|m| m.is_behind) || self.upstream(unit).iter().any(is_newer))
    }

    /// Whether a unit can be compiled against `unit`: it has metadata, and that is newer than that of all it depends on.
    pub(super) fn is_usable(&self, unit: &str) -> bool {
        let Some(own) = self.metadata(unit) else { return false };
        self.upstream(unit).iter().all(|dep| self.metadata(dep).is_some_and(|m| m.made <= own.made))
    }

    /// The files of the libraries whose metadata a run without the builder wrote.
    pub(super) fn libraries_here(&self) -> HashSet<String> {
        let states = self.states.lock().unwrap();
        self.files.iter().filter(|(unit, _)| states.get(*unit).and_then(|state| state.metadata).is_some_and(|m| m.here)).map(|(_, file)| file.clone()).collect()
    }

    /// `unit` was compiled from the sources with the digest `sources`, or stopped on its errors (`None`).
    pub(super) fn compiled(&self, unit: &str, sources: Option<u64>) {
        let number = self.compiles.fetch_add(1, Ordering::SeqCst);
        let mut states = self.states.lock().unwrap();
        let state = states.entry(unit.to_string()).or_default();
        state.built = number;
        state.is_broken = sources.is_none();
        state.metadata = sources.map(|sources| Metadata { made: number, sources, here: true, is_behind: false }).or(state.metadata);
    }

    /// The sources of `unit` have the digest `sources` now, and it is not compiled for them.
    pub(super) fn moved_on(&self, unit: &str, sources: u64) {
        let mut states = self.states.lock().unwrap();
        let state = states.entry(unit.to_string()).or_default();
        state.metadata = state.metadata.map(|m| Metadata { sources, is_behind: true, ..m });
    }

    /// The compiler could not read the text of `unit`.
    pub(super) fn unread(&self, unit: &str) {
        self.states.lock().unwrap().entry(unit.to_string()).or_default().is_broken = true;
    }

    /// The view of `unit` to record, whose shard references `deps`.
    pub(super) fn view(&self, unit: &str, deps: HashMap<String, u64>) -> UnitView {
        let State { built, metadata, .. } = self.of(unit);
        UnitView { deps, built, metadata }
    }
}
