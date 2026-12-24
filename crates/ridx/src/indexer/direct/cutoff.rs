/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which units of a fast-path run are compiled (prod-code, issue #7: every dependent of an edited crate was, though only
//! a body changed). A unit is compiled when its own sources changed, or when the interface of a crate it depends on did
//! (see [`super::interface`]). When only the positions of that crate's definitions moved, its shard's references are
//! moved to them instead ([`ridx_format::relocate`]), and it is not compiled.
//!
//! A unit not compiled keeps metadata built against its dependencies' older builds, which rustc refuses next to the
//! newer ones: before a unit is compiled, each unit it depends on whose metadata is older than one of its own
//! dependencies' is compiled first (see [`super::states`]).
//!
//! A crate with errors has the metadata of the text before, and those that depend on it are compiled against that. Where
//! there is none, or it is older than one of its dependencies', they keep their last index: Cargo would stop on the same
//! errors.

use super::coverage::canonical;
use super::graph::topo_sort_crates;
use super::states::States;
use super::unit_interface::{read_interface, sources_digest, UnitInterface};
use super::units::{read_record, recorded_own_hashes};
use super::views::{Metadata, Records};
use super::UnitOutcome;
use crate::indexer::extra_libraries;
use ridx_format::relocate::{relocate_reference_targets, Placement};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[path = "cutoff_extra.rs"]
mod extra;

/// A definition's position before an edit to its position after (line and column); `None` when two that started at one place
/// no longer do: a crate, and its first item when an item left out of the interface comes before it.
type PositionMap = HashMap<(u32, u32), Option<(u32, u32)>>;

/// A dependency whose definitions moved: its interface as a unit's shard has it, and now.
type Moved = (String, Arc<UnitInterface>, Arc<UnitInterface>);

/// A workspace unit: crate name, compiler arguments, environment, own source hashes, sidecar.
pub(crate) type UnitEntry = (String, Vec<String>, HashMap<String, String>, HashMap<String, u64>, PathBuf);

/// What a run is of.
pub(crate) struct Run<'a> {
    pub units: &'a HashMap<String, UnitEntry>,
    /// The other sidecars of each unit.
    pub aliases: &'a HashMap<String, Vec<PathBuf>>,
    /// Those with an edited source.
    pub changed: &'a HashSet<String>,
    pub dependencies_of: &'a HashMap<String, HashSet<String>>,
    pub records: Records,
    pub work_dir: &'a Path,
    /// The variant of the index.
    pub variant: &'a str,
    /// The directories of the packages that do not build on this platform.
    pub not_built_here: &'a [PathBuf],
}

/// What a run knows of the units and their records, shared by the units compiled at once.
pub(crate) struct Cutoff<'a> {
    run: Run<'a>,
    /// The units another depends on: only theirs is an interface to compare.
    depended_on: HashSet<&'a str>,
    states: States,
    /// The interface recorded for each unit before this run.
    before: HashMap<String, Arc<UnitInterface>>,
    /// That of the metadata each has now: none of a unit without metadata, or whose text does not balance.
    now: Mutex<HashMap<String, Arc<UnitInterface>>>,
    locks: HashMap<&'a str, Mutex<()>>,
    /// The units that keep their last index though another is due, by the reason.
    left_out: Mutex<BTreeMap<String, BTreeSet<String>>>,
    /// The units whose text the compiler could not read.
    unread: Mutex<BTreeSet<String>>,
    /// Those of the last run.
    was_unread: BTreeSet<String>,
    /// The libraries beside the index, and those of them that a unit may be compiled against (see [`extra`]).
    extras: HashSet<&'a str>,
    used: HashSet<String>,
    /// The units compiled against such libraries, with their views.
    joined: Mutex<BTreeMap<String, HashMap<String, u64>>>,
}

impl<'a> Cutoff<'a> {
    pub(crate) fn new(run: Run<'a>) -> Self {
        let states = States::read(run.units, upstream_of(run.units, run.dependencies_of), &run.records, &run.work_dir.join("target/ridx-direct/deps"));
        let depended_on: HashSet<&str> = run.dependencies_of.values().flatten().map(String::as_str).filter(|unit| run.units.contains_key(*unit)).collect();
        let (mut before, mut now) = (HashMap::new(), HashMap::new());
        for unit in &depended_on {
            let (recorded, current) = interfaces(&run, unit, states.metadata(unit));
            before.extend(recorded.map(|interface| (unit.to_string(), interface)));
            now.extend(current.map(|interface| (unit.to_string(), interface)));
        }
        let locks = run.units.keys().map(|unit| (unit.as_str(), Mutex::new(()))).collect();
        let extras: HashSet<&str> = run.units.iter().filter(|(_, (.., sidecar))| extra_libraries::is_one(sidecar)).map(|(unit, _)| unit.as_str()).collect();
        let was_unread = run.records.unread();
        let used = extra::used(&run, &states, &extras, &was_unread);
        let (now, left_out, unread, joined) = (Mutex::new(now), Mutex::default(), Mutex::default(), Mutex::default());
        Self { run, depended_on, states, before, now, locks, left_out, unread, was_unread, extras, used, joined }
    }

    /// Indexes a unit of the run, its dependencies done: compiles it, moves its references, or leaves it. `compile` is
    /// given the files of the libraries to take from where this path puts them.
    pub(crate) fn visit(&self, unit: &str, compile: &(impl Fn(&str, &HashSet<String>) -> UnitOutcome + Sync)) -> UnitOutcome {
        let Some((.., sidecar)) = self.run.units.get(unit) else { return UnitOutcome::Failed };
        if self.extras.contains(unit) {
            return self.visit_extra(unit, compile);
        }
        let seen = self.states.seen.get(unit).filter(|_| !self.run.changed.contains(unit));
        let Some((seen, moved)) = seen.and_then(|seen| Some((seen, self.moved_dependencies(unit, seen)?))) else { return self.compile_fresh(unit, compile) };
        if moved.is_empty() {
            return UnitOutcome::Skipped;
        }
        let Some(count) = self.relocate(unit, &moved) else { return self.compile_fresh(unit, compile) };
        let mut deps = seen.clone();
        deps.extend(moved.into_iter().map(|(dep, _, current)| (dep, current.sources)));
        self.run.records.store_view(unit, sidecar, &self.states.view(unit, deps));
        eprintln!("[ridx-direct] {unit} not compiled: what it depends on kept its interface, {count} references moved");
        UnitOutcome::Skipped
    }

    /// Says which units keep their last index, and records those whose text the compiler could not read.
    pub(crate) fn finish(self) {
        for (why, units) in self.left_out.into_inner().unwrap() {
            eprintln!("[ridx-direct] not compiled, {why}: {}", units.into_iter().collect::<Vec<_>>().join(", "));
        }
        self.run.records.store_unread(&self.unread.into_inner().unwrap());
    }

    /// The dependencies whose definitions moved since `unit`'s shard was written, which references them as in `seen`; `None`
    /// when one's interface changed, or is not known then or now.
    fn moved_dependencies(&self, unit: &str, seen: &HashMap<String, u64>) -> Option<Vec<Moved>> {
        let now = self.now.lock().unwrap();
        let mut moved = Vec::new();
        for dep in self.states.upstream(unit) {
            let Some(current) = now.get(dep) else {
                // One with errors that has no metadata has nothing new for it either.
                if self.states.is_broken(dep) && self.states.metadata(dep).is_none() {
                    continue;
                }
                return None;
            };
            let &seen = seen.get(dep)?;
            if seen == current.sources {
                continue;
            }
            let before = self.before.get(dep).filter(|before| before.sources == seen && before.fingerprint == current.fingerprint)?;
            moved.push((dep.clone(), before.clone(), current.clone()));
        }
        Some(moved)
    }

    /// Compiles `unit` after each unit it depends on whose metadata is older than a dependency's.
    fn compile_fresh(&self, unit: &str, compile: &(impl Fn(&str, &HashSet<String>) -> UnitOutcome + Sync)) -> UnitOutcome {
        if let Some(variant) = self.states.kept_from.get(unit) {
            return self.keep(unit, variant);
        }
        for dep in self.states.upstream(unit) {
            let _held = self.locks[dep.as_str()].lock().unwrap();
            if self.states.needs_compile(dep) && self.states.upstream(dep).iter().all(|d| self.states.is_usable(d)) {
                eprintln!("[ridx-direct] {dep} compiled again: its metadata is older than a dependency's");
                if self.compile_and_record(dep, compile) == UnitOutcome::Failed {
                    return UnitOutcome::Failed;
                }
            }
        }
        if let Some(dep) = self.states.upstream(unit).iter().find(|dep| !self.states.is_usable(dep)) {
            if let Some(broken) = self.states.broken_upstream(unit) {
                return self.leave_out(unit, format!("{broken} has errors"));
            }
            eprintln!("[ridx-direct] fallback to Cargo: '{unit}' needs '{dep}', which is not compiled here");
            return UnitOutcome::Failed;
        }
        let _held = self.locks[unit].lock().unwrap();
        self.compile_and_record(unit, compile)
    }

    /// The turn of a unit whose index is one of the variant `from`: its arguments may be those of another configuration, and
    /// Cargo builds it (review of PR #24), unless it would leave it out again.
    fn keep(&self, unit: &str, from: &str) -> UnitOutcome {
        let (name, _, env, ..) = &self.run.units[unit];
        if env.get("CARGO_MANIFEST_DIR").is_some_and(|dir| self.run.not_built_here.contains(&canonical(Path::new(dir)))) {
            return self.leave_out(unit, "a package that cannot build on this platform".into());
        }
        // It needs features this configuration leaves off, and the check with them failed on the text it has: every save in
        // the crate it uses went to Cargo, 20 to 45 s.
        if from == self.run.variant && !self.run.changed.contains(unit) {
            return self.leave_out(unit, "the builder could not compile it with the features it needs".into());
        }
        if let Some(broken) = self.states.broken_upstream(unit) {
            return self.leave_out(unit, format!("{broken} has errors"));
        }
        eprintln!("[ridx-direct] fallback to Cargo: '{name}' was kept from the index of another configuration");
        UnitOutcome::Failed
    }

    fn leave_out(&self, unit: &str, why: String) -> UnitOutcome {
        self.left_out.lock().unwrap().entry(why).or_default().insert(unit.to_string());
        UnitOutcome::LeftOut
    }

    fn compile_and_record(&self, unit: &str, compile: &(impl Fn(&str, &HashSet<String>) -> UnitOutcome + Sync)) -> UnitOutcome {
        let outcome = compile(unit, &self.states.libraries_here());
        match outcome {
            UnitOutcome::Built => self.built(unit),
            UnitOutcome::BuiltWithErrors => self.states.compiled(unit, None),
            // Its last index stays, and what is recorded of it.
            UnitOutcome::LeftOut => {
                self.states.unread(unit);
                self.unread.lock().unwrap().insert(unit.to_string());
                return outcome;
            }
            UnitOutcome::Skipped | UnitOutcome::Failed => {
                self.run.records.forget_view(unit);
                return outcome;
            }
        }
        let upstream = self.states.upstream(unit);
        // Of one with errors that is behind, the interface is of a later text than the library the unit was compiled against.
        let is_behind = |dep: &str| self.states.metadata(dep).is_some_and(|metadata| metadata.is_behind);
        let now = self.now.lock().unwrap();
        let deps = upstream.iter().filter(|dep| !is_behind(dep)).filter_map(|dep| Some((dep.clone(), now.get(dep)?.sources))).collect();
        drop(now);
        if !self.extras.contains(unit) && upstream.iter().any(|dep| self.extras.contains(dep.as_str())) {
            self.joined.lock().unwrap().insert(unit.to_string(), deps);
        } else {
            let (.., sidecar) = &self.run.units[unit];
            self.run.records.store_view(unit, sidecar, &self.states.view(unit, deps));
        }
        outcome
    }

    /// `unit` has new metadata, of the sources the driver recorded that it compiled.
    fn built(&self, unit: &str) {
        let (.., sidecar) = &self.run.units[unit];
        let own = read_record(sidecar).and_then(|record| recorded_own_hashes(&record, self.run.work_dir));
        self.states.compiled(unit, Some(own.as_ref().map_or(0, sources_digest)));
        self.know(unit, own.filter(|_| self.depended_on.contains(unit)).and_then(|own| read_interface(self.run.work_dir, &own)));
    }

    /// `unit` has this interface now for those that depend on it.
    fn know(&self, unit: &str, interface: Option<UnitInterface>) {
        if let Some(interface) = &interface {
            self.run.records.store_interface(unit, interface);
        }
        let mut now = self.now.lock().unwrap();
        match interface {
            Some(interface) => now.insert(unit.to_string(), Arc::new(interface)),
            None => now.remove(unit),
        };
    }

    /// Moves the references of `unit`'s shard into the files of `moved`; `None` when one cannot be placed, and the unit is to
    /// be compiled.
    fn relocate(&self, unit: &str, moved: &[Moved]) -> Option<usize> {
        let (.., env, _, sidecar) = self.run.units.get(unit)?;
        let side: serde_json::Value = serde_json::from_slice(&std::fs::read(sidecar).ok()?).ok()?;
        let shard = PathBuf::from(side["object_path"].as_str()?);
        let manifest_dir = env.get("CARGO_MANIFEST_DIR").map(PathBuf::from);
        // Each moved file, by its canonical path: old position to new.
        let mut files: HashMap<PathBuf, PositionMap> = HashMap::new();
        for (_, old, current) in moved {
            for (name, positions) in &current.files {
                let before = old.files.get(name)?;
                if before == positions {
                    continue;
                }
                let path = self.run.work_dir.join(name).canonicalize().ok()?;
                let places: &mut PositionMap = files.entry(path).or_default();
                for (old, new) in before.iter().zip(positions) {
                    let place = places.entry(*old).or_insert(Some(*new));
                    *place = place.filter(|place| place == new);
                }
            }
        }
        let mut resolved: HashMap<String, Vec<PathBuf>> = HashMap::new();
        let moved_count = relocate_reference_targets(&shard, |target_file, line, col| {
            let candidates = resolved.entry(target_file.to_string()).or_insert_with(|| candidate_files(target_file, self.run.work_dir, manifest_dir.as_deref()));
            let hits: Vec<&PathBuf> = candidates.iter().filter(|c| files.contains_key(*c)).collect();
            match hits.as_slice() {
                // A name no file stands for (rewritten by `--remap-path-prefix`, review of 2a030462) may be a moved
                // file's when it ends as one does.
                [] if candidates.is_empty() && Path::new(target_file).file_name().is_some_and(|n| files.keys().any(|f| f.file_name() == Some(n))) => Placement::Unknown,
                [] => Placement::Same,
                [file] if candidates.len() == 1 => files[*file].get(&(line, col)).copied().flatten().map_or(Placement::Unknown, |(l, c)| Placement::Moved(l, c)),
                // Two files the name may stand for, one of them moved: not told apart.
                _ => Placement::Unknown,
            }
        });
        moved_count.ok().flatten()
    }
}

/// The interface recorded for `unit`, as those that depend on it may have it, and that of its `metadata`.
fn interfaces(run: &Run, unit: &str, metadata: Option<Metadata>) -> (Option<Arc<UnitInterface>>, Option<Arc<UnitInterface>>) {
    let is_changed = run.changed.contains(unit);
    let is_current = |interface: &UnitInterface| metadata.is_none_or(|m| m.sources == interface.sources);
    // With its positions only where references are moved from them.
    let head = run.records.interface(unit, false);
    let recorded = if is_changed || !head.as_ref().is_some_and(is_current) { run.records.interface(unit, true) } else { head }.map(Arc::new);
    let Some(metadata) = metadata else { return (recorded, None) };
    if recorded.as_ref().is_some_and(|interface| interface.sources == metadata.sources) {
        return (recorded.clone(), recorded);
    }
    // The metadata is of the text on disk: read now, the record a later edit is compared with.
    let (.., own, _) = &run.units[unit];
    let read = (!is_changed && sources_digest(own) == metadata.sources).then(|| read_interface(run.work_dir, own)).flatten();
    if let Some(interface) = &read {
        run.records.store_interface(unit, interface);
    }
    (recorded, read.map(Arc::new))
}

/// The existing files a reference's target file may name: as given when absolute, else relative to the workspace (as
/// rustc names a crate's files compiled from there) or to the referring package (as the driver records its own).
fn candidate_files(name: &str, work_dir: &Path, manifest_dir: Option<&Path>) -> Vec<PathBuf> {
    let path = Path::new(name);
    let tried: Vec<PathBuf> = if path.is_absolute() { vec![path.to_path_buf()] } else { [Some(work_dir), manifest_dir].into_iter().flatten().map(|d| d.join(path)).collect() };
    let mut out: Vec<PathBuf> = tried.into_iter().filter_map(|p| p.canonicalize().ok()).collect();
    out.dedup();
    out
}

/// The units each of `units` depends on, directly or not, dependencies first.
pub(super) fn upstream_of(units: &HashMap<String, UnitEntry>, dependencies_of: &HashMap<String, HashSet<String>>) -> HashMap<String, Vec<String>> {
    let order = topo_sort_crates(&units.keys().cloned().collect(), dependencies_of).unwrap_or_default();
    let rank: HashMap<&str, usize> = order.iter().enumerate().map(|(i, unit)| (unit.as_str(), i)).collect();
    let of = |unit: &String| {
        let direct = |unit: &str| dependencies_of.get(unit).into_iter().flatten().map(String::as_str);
        let (mut seen, mut stack): (HashSet<&str>, Vec<&str>) = (HashSet::new(), direct(unit).collect());
        while let Some(dep) = stack.pop() {
            if dep != unit && units.contains_key(dep) && seen.insert(dep) {
                stack.extend(direct(dep));
            }
        }
        let mut upstream: Vec<String> = seen.into_iter().map(str::to_string).collect();
        upstream.sort_by_key(|dep| rank.get(dep.as_str()).copied().unwrap_or(usize::MAX));
        upstream
    };
    units.keys().map(|unit| (unit.clone(), of(unit))).collect()
}

#[cfg(test)]
#[path = "cutoff_tests.rs"]
mod tests;
