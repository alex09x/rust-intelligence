/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Dependency graph construction, reverse dependency discovery, and topological sorting for direct crate execution.

use super::libraries::{externs, file_stem, is_lib};
use super::WorkspaceCrateEntry;
use crate::indexer::extra_libraries;
use std::collections::{HashMap, HashSet, VecDeque};

/// Builds direct dependency and reverse-dependency (rdep) graphs among workspace targets.
pub fn build_workspace_dependency_graphs(workspace_crates: &[WorkspaceCrateEntry]) -> (HashMap<String, HashSet<String>>, HashMap<String, HashSet<String>>) {
    let (mut by_file, mut by_name) = (HashMap::new(), HashMap::<&str, Vec<&str>>::new());
    for (library, name, args, .., sidecar) in workspace_crates.iter().filter(|(_, _, args, ..)| is_lib(args)) {
        by_file.insert(file_stem(name, args), library.as_str());
        // One beside the index is of the units that name its file.
        if !extra_libraries::is_one(sidecar) {
            by_name.entry(name).or_default().push(library);
        }
    }

    let mut dependencies_of: HashMap<String, HashSet<String>> = HashMap::new();
    let mut rdeps_of: HashMap<String, HashSet<String>> = HashMap::new();
    for (target_id, _, args, ..) in workspace_crates {
        let deps = dependencies_of.entry(target_id.clone()).or_default();
        for (name, file) in externs(args) {
            // The file tells the library. A package can have several of one name, with other features, and a unit can use
            // one under another name: such a unit was not compiled after an edit of the library. On Windows the library of
            // a macro has no `lib` before its name.
            let file = file.and_then(|file| file.file_stem()?.to_str()).unwrap_or_default();
            let of_file = [file, &format!("lib{file}")].into_iter().find_map(|file| by_file.get(file)).map(std::slice::from_ref);
            // A unit kept from an earlier run names a file of that run, which still tells the crate.
            let krate = file.split('-').next().unwrap_or_default();
            let of_crate = || [krate.strip_prefix("lib").unwrap_or(krate), krate, name].into_iter().find_map(|name| by_name.get(name)).map(Vec::as_slice);
            let libraries = of_file.or_else(of_crate).unwrap_or_default();
            for library in libraries.iter().filter(|library| *library != target_id) {
                deps.insert(library.to_string());
                rdeps_of.entry(library.to_string()).or_default().insert(target_id.clone());
            }
        }
    }

    (dependencies_of, rdeps_of)
}

/// Computes a topological ordering of `crates` such that dependencies run before dependents.
pub fn topo_sort_crates(crates: &HashSet<String>, dependencies_of: &HashMap<String, HashSet<String>>) -> Option<Vec<String>> {
    let mut waits_for: HashMap<&str, usize> = HashMap::new();
    let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
    for krate in crates {
        let dependencies: Vec<&String> = dependencies_of.get(krate).into_iter().flatten().filter(|d| crates.contains(*d)).collect();
        waits_for.insert(krate, dependencies.len());
        for dependency in dependencies {
            dependents.entry(dependency).or_default().push(krate);
        }
    }
    let mut ready: VecDeque<&str> = waits_for.iter().filter(|(_, &left)| left == 0).map(|(krate, _)| *krate).collect();
    let mut sorted = Vec::with_capacity(crates.len());
    while let Some(krate) = ready.pop_front() {
        sorted.push(krate.to_string());
        for dependent in dependents.get(krate).into_iter().flatten() {
            if let Some(left) = waits_for.get_mut(dependent) {
                *left -= 1;
                if *left == 0 {
                    ready.push_back(dependent);
                }
            }
        }
    }
    // The crates of a cycle are never ready.
    (sorted.len() == crates.len()).then_some(sorted)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `app` was not compiled after an edit of `base`, which it has as `core_base`.
    #[test]
    fn test_a_unit_depends_on_the_library_whose_file_it_names() {
        let unit = |id: &str, name: &str, args: &[&str]| -> WorkspaceCrateEntry {
            let extra = format!("extra-filename={}", id.strip_prefix(name).unwrap());
            let args = ["rustc", "-C", &extra].iter().chain(args).map(|arg| arg.to_string()).collect();
            (id.into(), name.into(), args, HashMap::new(), HashMap::new(), std::path::PathBuf::new())
        };
        let mut beside = unit("base-4", "base", &[]);
        beside.5 = "/variant/.extra/.deps/base-4.json".into();
        let units = [
            unit("base-1", "base", &[]),
            unit("base-2", "base", &["--cfg", "feature=\"cli\""]),
            unit("base-3", "base", &["--test"]),
            unit("app-4", "app", &["--extern", "core_base=/deps/libbase-1.rmeta", "--extern", "std"]),
            unit("ui-5", "ui", &["--extern=priv,noprelude:base=/deps/libbase-2.rlib"]),
            unit("kept-6", "kept", &["--extern", "base=/before/libbase-9.rmeta"]),
            unit("old-7", "old", &["--extern", "core_base=/before/libbase-9.rmeta"]),
            unit("win-8", "win", &["--extern", "core_base=/deps/base-2.dll"]),
            unit("it-9", "it", &["--test", "--extern", "base=/deps/libbase-4.rmeta"]),
            beside,
        ];
        let (dependencies, dependents) = build_workspace_dependency_graphs(&units);
        let of = |graph: &HashMap<String, HashSet<String>>, unit: &str| {
            let mut found: Vec<String> = graph.get(unit).into_iter().flatten().cloned().collect();
            found.sort();
            found.join(" ")
        };
        assert_eq!(of(&dependencies, "app-4"), "base-1", "under another name");
        assert_eq!(of(&dependencies, "ui-5"), "base-2", "the one with the feature");
        assert_eq!(of(&dependencies, "kept-6"), "base-1 base-2", "of an earlier run");
        assert_eq!(of(&dependencies, "old-7"), "base-1 base-2", "of an earlier run, under another name");
        assert_eq!(of(&dependencies, "win-8"), "base-2", "a macro on Windows");
        assert_eq!(of(&dependencies, "it-9"), "base-4", "one beside the index");
        assert_eq!((of(&dependents, "base-1"), of(&dependents, "base-2")), ("app-4 kept-6 old-7".into(), "kept-6 old-7 ui-5 win-8".into()));
    }

    #[test]
    fn test_topo_sort_order() {
        let mut crates = HashSet::new();
        crates.insert("a".to_string());
        crates.insert("b".to_string());
        crates.insert("c".to_string());

        let mut deps = HashMap::new();
        let mut b_deps = HashSet::new();
        b_deps.insert("a".to_string());
        deps.insert("b".to_string(), b_deps);

        let mut c_deps = HashSet::new();
        c_deps.insert("b".to_string());
        deps.insert("c".to_string(), c_deps);

        let sorted = topo_sort_crates(&crates, &deps).unwrap();
        let pos_a = sorted.iter().position(|x| x == "a").unwrap();
        let pos_b = sorted.iter().position(|x| x == "b").unwrap();
        let pos_c = sorted.iter().position(|x| x == "c").unwrap();

        assert!(pos_a < pos_b);
        assert!(pos_b < pos_c);
        // A dependency that is not among them is not waited for, and a cycle has no order.
        assert_eq!(topo_sort_crates(&HashSet::from(["c".to_string()]), &deps), Some(vec!["c".to_string()]));
        deps.insert("a".to_string(), HashSet::from(["c".to_string()]));
        assert_eq!(topo_sort_crates(&crates, &deps), None);
    }
}

/// How the compilation of a unit ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UnitOutcome {
    Built,
    /// The compiler stopped on the unit's errors after the driver indexed what resolved: the unit has its index, and its
    /// dependents have the library of the text before.
    BuiltWithErrors,
    /// Not compiled: nothing it depends on changed what it sees (see `cutoff`).
    Skipped,
    /// It keeps its last index though that is of another text, or its dependencies changed: it cannot be compiled now, and
    /// Cargo could not do it either.
    LeftOut,
    /// Not compiled, and not indexed: the run goes to Cargo.
    Failed,
}

/// Runs `run` on each target of `order` (dependencies before dependents), up to `jobs` at once: a target starts when
/// each of its dependencies in `order` has finished, as Cargo schedules units. One at a time, a comment edit in ridx's
/// own lib took 28 s for its 7 units (lib, lib tests, test binaries), against 9 s under Cargo (prod-code, issue #7).
///
/// Whether all had their turn: none starts after a failure.
pub(crate) fn run_in_parallel(order: &[String], dependencies_of: &HashMap<String, HashSet<String>>, jobs: usize, run: impl Fn(&str) -> UnitOutcome + Sync) -> bool {
    let in_order: HashSet<&str> = order.iter().map(String::as_str).collect();
    let (mut started, mut done) = (HashSet::new(), HashSet::new());
    let (mut running, mut failed) = (0usize, false);
    let (tx, rx) = std::sync::mpsc::channel::<(&str, UnitOutcome)>();
    let run = &run;
    std::thread::scope(|s| loop {
        for t in order.iter().map(String::as_str) {
            if failed || running >= jobs.max(1) {
                break;
            }
            if started.contains(t) {
                continue;
            }
            let mut deps = dependencies_of.get(t).into_iter().flatten().map(String::as_str).filter(|d| in_order.contains(d));
            if deps.all(|d| done.contains(d)) {
                started.insert(t);
                running += 1;
                let tx = tx.clone();
                s.spawn(move || {
                    let _ = tx.send((t, run(t)));
                });
            }
        }
        if running == 0 {
            break;
        }
        let Ok((t, outcome)) = rx.recv() else { break };
        running -= 1;
        failed |= outcome == UnitOutcome::Failed;
        done.insert(t);
    });
    !failed && started.len() == in_order.len()
}

/// How many units compile at once: the machine's cores, as Cargo runs them, at most 8 (a driver takes 1.5–3 GB on a
/// large crate), and one with `--low-memory`.
pub(crate) fn direct_jobs() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).min(super::super::low_memory::at_most(8))
}

#[cfg(test)]
mod schedule_tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn test_units_run_at_once_after_their_dependencies() {
        let order: Vec<String> = ["lib", "lib_test", "e2e", "bin"].map(String::from).to_vec();
        let deps: HashMap<String, HashSet<String>> = ["lib_test", "e2e", "bin"].iter().map(|t| (t.to_string(), HashSet::from(["lib".to_string()]))).collect();
        let (log, live, peak) = (Mutex::new(Vec::new()), Mutex::new(0usize), Mutex::new(0usize));
        let ran = run_in_parallel(&order, &deps, 4, |t| {
            let n = {
                let mut l = live.lock().unwrap();
                *l += 1;
                *l
            };
            let mut p = peak.lock().unwrap();
            *p = (*p).max(n);
            drop(p);
            std::thread::sleep(std::time::Duration::from_millis(50));
            *live.lock().unwrap() -= 1;
            log.lock().unwrap().push(t.to_string());
            UnitOutcome::Built
        });
        assert!(ran);
        let log = log.into_inner().unwrap();
        assert_eq!(log[0], "lib", "the dependency first: {log:?}");
        assert_eq!(log.len(), 4);
        assert_eq!(peak.into_inner().unwrap(), 3, "the three dependents at once");
    }

    #[test]
    fn test_a_failure_starts_nothing_after_it() {
        let order: Vec<String> = ["lib", "dependent"].map(String::from).to_vec();
        let deps = HashMap::from([("dependent".to_string(), HashSet::from(["lib".to_string()]))]);
        let ran = Mutex::new(Vec::new());
        let outcome = run_in_parallel(&order, &deps, 4, |t| {
            ran.lock().unwrap().push(t.to_string());
            if t == "lib" {
                UnitOutcome::Failed
            } else {
                UnitOutcome::Built
            }
        });
        assert!(!outcome);
        assert_eq!(ran.into_inner().unwrap(), ["lib"]);
        assert!(run_in_parallel(&[], &deps, 4, |_| UnitOutcome::Failed), "nothing to run");
    }
}
