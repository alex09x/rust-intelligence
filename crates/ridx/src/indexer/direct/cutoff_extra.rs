/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The libraries beside the index in a run of the fast path (see [`crate::indexer::extra_libraries`]). One is in no shard,
//! and only the units compiled against it need it compiled: after a save that left its interface as it was, its record gets
//! the new text, and it is compiled when such a unit is. A unit compiled against one names units that the index does not
//! hold. It comes to name those of the index when the run is over, and they are as they stay.

use super::super::units::{read_record, recorded_own_hashes, refresh_aliases, source_hashes};
use super::*;
use crate::indexer::adopt::Libraries;
use crate::indexer::replace_file::write_replacing;
use serde_json::Value;

/// Those of the libraries `extras` that a unit may be compiled against in this run. The others only have users that keep an
/// older index.
pub(super) fn used(run: &Run, states: &States, extras: &HashSet<&str>, was_unread: &BTreeSet<String>) -> HashSet<String> {
    if extras.is_empty() {
        return HashSet::new();
    }
    let is_compiled = |unit: &&String| match extras.contains(unit.as_str()) {
        true => states.is_broken(unit) || was_unread.contains(*unit),
        false => !states.kept_from.contains_key(*unit),
    };
    run.units.keys().filter(is_compiled).flat_map(|unit| states.upstream(unit)).filter(|dep| extras.contains(dep.as_str())).cloned().collect()
}

impl Cutoff<'_> {
    /// The turn of such a library. It is compiled when its interface changed, or one it depends on, and those that use it are
    /// to be compiled after it, and when it has errors that an edit may have mended.
    pub(super) fn visit_extra(&self, unit: &str, compile: &(impl Fn(&str, &HashSet<String>) -> UnitOutcome + Sync)) -> UnitOutcome {
        let is_changed = self.run.changed.contains(unit);
        let has_errors = self.states.is_broken(unit) || (is_changed && self.was_unread.contains(unit));
        let seen = self.states.seen.get(unit);
        if !has_errors && !self.used.contains(unit) {
            if is_changed {
                self.take_text(unit, seen.cloned().unwrap_or_default(), true);
            }
            return UnitOutcome::Skipped;
        }
        let Some((seen, moved)) = seen.and_then(|seen| Some((seen, self.moved_dependencies(unit, seen)?))) else { return self.compile_fresh(unit, compile) };
        let is_moved = !moved.is_empty();
        let mut deps = seen.clone();
        deps.extend(moved.into_iter().map(|(dep, _, current)| (dep, current.sources)));
        if is_changed {
            if has_errors || !self.take_text(unit, deps, false) {
                return self.compile_fresh(unit, compile);
            }
        } else if is_moved {
            let (.., sidecar) = &self.run.units[unit];
            self.run.records.store_view(unit, sidecar, &self.states.view(unit, deps));
        }
        UnitOutcome::Skipped
    }

    /// Records that `unit` has the text on disk, for which it is not compiled now: when that has the interface of the text
    /// before, or `any`. Says whether it did.
    fn take_text(&self, unit: &str, deps: HashMap<String, u64>, any: bool) -> bool {
        let (.., sidecar) = &self.run.units[unit];
        let Some((record, own)) = with_text_on_disk(sidecar, self.run.work_dir) else { return false };
        let interface = read_interface(self.run.work_dir, &own);
        let is_same = interface.as_ref().zip(self.before.get(unit)).is_some_and(|(now, before)| now.fingerprint == before.fingerprint);
        let Some(bytes) = serde_json::to_vec_pretty(&record).ok().filter(|_| is_same || any) else { return false };
        if write_replacing(sidecar, &bytes).is_err() {
            return false;
        }
        self.states.moved_on(unit, sources_digest(&own));
        self.know(unit, interface);
        self.run.records.store_view(unit, sidecar, &self.states.view(unit, deps));
        true
    }

    /// Has the units that were compiled against such libraries name those of the index, as `adopt` has the ones the builder
    /// compiled. Before that nothing is recorded of them: a run stopped here compiles them again.
    pub(crate) fn join(&self) {
        let joined = std::mem::take(&mut *self.joined.lock().unwrap());
        if joined.is_empty() {
            return;
        }
        let records_of = |are_beside: bool| -> Vec<Value> {
            let units = self.run.units.iter().filter(|(unit, _)| self.extras.contains(unit.as_str()) == are_beside);
            units.filter_map(|(_, (.., sidecar))| read_record(sidecar)).collect()
        };
        let libraries = Libraries::of(&records_of(false), &records_of(true));
        for (unit, deps) in joined {
            let (.., sidecar) = &self.run.units[&unit];
            let Some(mut record) = read_record(sidecar) else { continue };
            libraries.join(&mut record);
            if serde_json::to_vec_pretty(&record).is_ok_and(|bytes| write_replacing(sidecar, &bytes).is_ok()) {
                refresh_aliases(sidecar, self.run.aliases.get(&unit).map_or(&[], Vec::as_slice));
                self.run.records.store_view(&unit, sidecar, &self.states.view(&unit, deps));
            }
        }
    }
}

/// The record at `sidecar` with the text that the sources of its library have now, and the hashes of these (see
/// [`recorded_own_hashes`]). A source that is gone is none of them any more.
fn with_text_on_disk(sidecar: &Path, work_dir: &Path) -> Option<(Value, HashMap<String, u64>)> {
    let mut record = read_record(sidecar)?;
    let now = |file: &str| std::fs::read(file).ok().map(|text| source_hashes(&text).1);
    let own: BTreeMap<String, u64> = record["own_sources"].as_array()?.iter().filter_map(Value::as_str).filter_map(|file| Some((file.to_string(), now(file)?))).collect();
    // A source has several names there.
    for (name, hash) in record["file_hashes"].as_object_mut()? {
        let file = work_dir.join(name).canonicalize().ok();
        if let Some(now) = file.and_then(|file| own.get(&*file.to_string_lossy())) {
            *hash = (*now).into();
        }
    }
    record["own_sources"] = own.into_keys().collect();
    let own = recorded_own_hashes(&record, work_dir)?;
    Some((record, own))
}

#[cfg(test)]
#[path = "extra_tests.rs"]
mod tests;
