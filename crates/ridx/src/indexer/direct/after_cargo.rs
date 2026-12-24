/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a run of the builder leaves the fast path to compare the next edits with (see [`super::cutoff`]).

use super::cutoff::{upstream_of, UnitEntry};
use super::graph::{build_workspace_dependency_graphs, topo_sort_crates};
use super::unit_interface::{read_interface, sources_digest};
use super::units::{hash_matches, read_all, source_hashes};
use super::views::{Metadata, Recorded, Records, UnitView};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::{Instant, SystemTime};

/// What a run of the builder tells of units by their names.
#[derive(Debug, Default)]
pub(crate) struct Told {
    /// The libraries of targets behind features that it neither compiled nor found compiled. Where nothing is recorded of
    /// one, its library may be of another text.
    pub older: HashSet<String>,
    /// The units of these targets that it found compiled, with all they use as it is now.
    pub found: HashSet<String>,
}

/// After a check that began at `since` and ended `ok` or not. A unit it compiled was compiled against its dependencies as
/// they are now: the interface of each unit another depends on is recorded, and for each unit a view of them. After a
/// complete check that holds for those taken over from another variant too. The others are as they were, some of them behind
/// one with errors, and what is recorded of them stays.
pub(crate) fn record(variant_out_dir: &Path, work_dir: &Path, since: SystemTime, ok: bool, told: &Told) {
    let started = Instant::now();
    let Some((_, units, _)) = read_all(variant_out_dir, work_dir) else { return };
    let (dependencies_of, rdeps_of) = build_workspace_dependency_graphs(&units);
    let units: HashMap<String, UnitEntry> = units.into_iter().map(|(t, n, a, e, f, p)| (t, (n, a, e, f, p))).collect();
    let upstream = upstream_of(&units, &dependencies_of);
    let records = Records::new(&work_dir.join("target/ridx-direct"));
    let recorded: HashMap<&str, Recorded> = units.iter().map(|(unit, (.., sidecar))| (unit.as_str(), records.read(unit, sidecar))).collect();
    let sources: HashMap<&str, u64> = units.iter().map(|(unit, (.., own, _))| (unit.as_str(), sources_digest(own))).collect();
    // One number for all it compiled.
    let made = recorded.values().filter_map(|unit| unit.view.as_ref()).map(|view| view.metadata.map_or(0, |m| m.made).max(view.built)).max().unwrap_or(0) + 1;
    let is_new = |sidecar: &Path| ok || std::fs::metadata(sidecar).and_then(|meta| meta.modified()).is_ok_and(|at| at >= since);
    let mut count = 0;
    // When the library of each was made.
    let mut numbers: HashMap<String, u64> = HashMap::new();
    // The units others are not compiled behind, and those of them whose text the compiler could not read.
    let (mut held, mut unread) = (BTreeSet::new(), BTreeSet::new());
    for unit in topo_sort_crates(&units.keys().cloned().collect(), &dependencies_of).unwrap_or_default() {
        let (.., own, sidecar) = &units[&unit];
        let Recorded { view, has_errors, kept_from } = &recorded[unit.as_str()];
        // Such a unit has the index of another configuration, or of a text before.
        if kept_from.is_some() {
            held.insert(unit);
            continue;
        }
        let is_older = told.older.contains(&unit);
        let is_current = !is_older && (told.found.contains(&unit) || is_new(sidecar));
        let newest = upstream[&unit].iter().filter_map(|dep| numbers.get(dep)).max().copied().unwrap_or(0);
        if !is_current || view.as_ref().is_some_and(|view| holds(view, *has_errors, newest)) {
            numbers.insert(unit.clone(), view.as_ref().and_then(|view| view.metadata).map_or(0, |metadata| metadata.made));
            if view.is_none() && is_older {
                records.store_view(&unit, sidecar, &UnitView::default());
            }
            let is_on_disk = |(file, &hash): (&String, &u64)| std::fs::read(work_dir.join(file)).is_ok_and(|text| hash_matches(source_hashes(&text), hash));
            if *has_errors {
                held.insert(unit);
            } else if (is_older || !ok) && !upstream[&unit].iter().any(|dep| held.contains(dep)) && !own.iter().all(is_on_disk) {
                unread.insert(unit.clone());
                held.insert(unit);
            }
            continue;
        }
        let own_sources = sources[unit.as_str()];
        if *has_errors {
            held.insert(unit.clone());
        } else if rdeps_of.get(&unit).is_some_and(|dependents| !dependents.is_empty()) && records.interface(&unit, false).is_none_or(|i| i.sources != own_sources) {
            if let Some(interface) = read_interface(work_dir, own) {
                records.store_interface(&unit, &interface);
            }
        }
        // With errors, it has the library it had.
        let view = view.clone().filter(|_| *has_errors).map(|view| UnitView { built: made, ..view }).unwrap_or_else(|| {
            let deps = upstream[&unit].iter().map(|dep| (dep.clone(), sources[dep.as_str()])).collect();
            let metadata = (!has_errors).then_some(Metadata { made, sources: own_sources, here: false, is_behind: false });
            UnitView { deps, built: made, metadata }
        });
        numbers.insert(unit.clone(), view.metadata.map_or(0, |metadata| metadata.made));
        records.store_view(&unit, sidecar, &view);
        count += 1;
    }
    records.store_unread(&unread);
    eprintln!("[ridx-direct] interfaces and views of {count} units recorded in {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
}

/// Whether `view` says of a unit what it is after a run that has it as it is now, and the libraries it uses, the `newest` of
/// which has this number. One compiled again with nothing new in it has the record it had, and so the view. What the fast
/// path compiled last stays: to the builder its text is an old one, by the date of the file.
fn holds(view: &UnitView, has_errors: bool, newest: u64) -> bool {
    match view.metadata {
        _ if has_errors => view.built >= newest,
        Some(metadata) => metadata.here || !metadata.is_behind && metadata.made >= newest,
        None => false,
    }
}
