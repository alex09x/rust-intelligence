/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The targets that a run of the builder left without an index, and why ([`NotIndexed`]). An answer from the index says nothing of
//! the code in them, and a client could not tell. A target that has the index of an earlier run is none of them.
//!
//! What failed is known: the driver keeps a note of each crate that did not compile (`ridx_format::FAILED_ENV`), and Cargo names the
//! build scripts that ran. The builder goes on after a failure and compiles all that does not need what failed. So a target without
//! an index and without a note of its own needs something that failed, or the check leaves it out.

use super::direct::coverage::canonical;
use super::extra_libraries::args_of;
use super::feature_graph::{PackageTarget, ResolvedFeatureGraph, ResolvedPackageNode};
use super::last_good::{object_of, sidecars, unit_of};
use ridx_format::{NotIndexed, TargetKind, WhyNotIndexed, FAILED_ENV};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The directory where the driver leaves its notes while a run of the builder goes on, and the one in it for the checks of the targets
/// behind features: with these a library can fail that the check of the workspace compiles.
pub(super) struct Notes(PathBuf);

const BEHIND_FEATURES: &str = "behind_features";

impl Notes {
    pub(super) fn start(variant_out_dir: &Path) -> Self {
        let dir = variant_out_dir.join(".failed");
        // A run that was stopped has left its own.
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(dir.join(BEHIND_FEATURES));
        Self(dir)
    }

    /// Has the driver leave them there.
    pub(super) fn env(&self) -> (String, String) {
        (FAILED_ENV.to_string(), self.0.display().to_string())
    }

    /// The same for the checks of the targets behind features, in a run that has `envs`.
    pub(super) fn env_behind_features(envs: &[(String, String)]) -> Option<(&str, PathBuf)> {
        let (_, dir) = envs.iter().find(|(name, _)| name == FAILED_ENV)?;
        Some((FAILED_ENV, Path::new(dir).join(BEHIND_FEATURES)))
    }
}

impl Drop for Notes {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// How a run of the builder ended.
pub(super) struct Run<'a> {
    pub graph: &'a ResolvedFeatureGraph,
    /// The one package that was asked for.
    pub package: Option<&'a str>,
    /// The ids of the packages whose build script did not run to its end.
    pub failed_scripts: &'a HashSet<String>,
    /// The crates that do not build on this platform. What uses them was compiled without them.
    pub stand_ins: &'a [String],
    /// Whether all that failed is known: nothing did, or Cargo told what it compiled.
    pub is_told: bool,
    /// Whether no build script is compiled as it is written.
    pub without_scripts: bool,
}

/// A crate as the compiler is given it: the directory of its package, its name and its root file, and whether with its unit tests.
#[derive(Debug, PartialEq, Eq, Hash)]
struct Crate {
    package: PathBuf,
    name: String,
    root: PathBuf,
    tests: bool,
}

/// The crates that those records in `dir` are of which `picks` takes.
fn crates_in(dir: &Path, picks: impl Fn(&Value) -> bool) -> HashSet<Crate> {
    let records = sidecars(dir, SystemTime::UNIX_EPOCH).into_iter().map(|(_, record, _)| record).filter(picks);
    records.filter_map(|record| crate_of(&record)).collect()
}

fn crate_of(record: &Value) -> Option<Crate> {
    let unit = unit_of(record)?;
    let tests = args_of(record).iter().any(|arg| arg == "--test");
    Some(Crate { package: canonical(Path::new(&unit.root)), name: unit.name, root: canonical(&unit.source?), tests })
}

/// Something that failed: the id of its package, and whether it is the build script. Else it is the library.
type Cause<'a> = (&'a str, bool);

struct Search<'a> {
    run: &'a Run<'a>,
    indexed: &'a HashSet<Crate>,
    failed: HashSet<Crate>,
    /// What keeps the library of a package from being compiled, by the ids of the packages asked about.
    causes: RefCell<HashMap<&'a str, BTreeSet<Cause<'a>>>>,
}

impl Run<'_> {
    /// The targets of the workspace that the index with the records in `deps_dir` has no data for.
    pub(super) fn not_indexed(&self, deps_dir: &Path, notes: &Notes) -> Vec<NotIndexed> {
        let has_index = |record: &Value| record["is_dependency"] != true && object_of(record).is_some_and(|index| index.is_file());
        let indexed = crates_in(deps_dir, has_index);
        let search = |failed: &Path| Search { run: self, indexed: &indexed, failed: crates_in(failed, |_| true), causes: RefCell::default() };
        let (search, behind_features) = (search(&notes.0), search(&notes.0.join(BEHIND_FEATURES)));
        let mut missing = Vec::new();
        for (id, package) in self.graph.nodes.iter().filter(|(_, package)| package.is_workspace_member) {
            for target in &package.targets {
                let has_unit_tests = target.test && matches!(target.kind, TargetKind::Lib | TargetKind::Bin | TargetKind::Example);
                for tests in [false, true].into_iter().filter(|&tests| !tests || has_unit_tests) {
                    if !has(&indexed, package, target, tests) {
                        // One behind features is compiled by its name, whatever its package says of it, and without its unit tests.
                        let has_own_check = !tests && target.required_features.iter().any(|feature| !package.enabled_features.contains(feature));
                        let (reason, needs) = if has_own_check { behind_features.why(id, package, target, tests) } else { search.why(id, package, target, tests) };
                        // Nothing keeps it from being compiled, and yet it was not.
                        let reason = if has_own_check && reason == WhyNotIndexed::LeftOut { WhyNotIndexed::Unknown } else { reason };
                        let (package, target, kind) = (package.name.clone(), target.name.clone(), target.kind.to_string());
                        missing.push(NotIndexed { package, target, kind, tests, reason, needs });
                    }
                }
            }
        }
        missing
    }
}

/// Whether `crates` has the target. A test or benchmark is compiled as such or, with `harness = false`, as a program.
fn has(crates: &HashSet<Crate>, package: &ResolvedPackageNode, target: &PackageTarget, tests: bool) -> bool {
    let has = |tests: bool| {
        let (name, root) = (target.name.replace('-', "_"), canonical(&target.src));
        crates.contains(&Crate { package: package.manifest_dir.clone(), name, root, tests })
    };
    has(tests) || matches!(target.kind, TargetKind::Test | TargetKind::Bench) && has(true)
}

impl<'a> Search<'a> {
    fn why(&self, id: &'a str, package: &'a ResolvedPackageNode, target: &'a PackageTarget, tests: bool) -> (WhyNotIndexed, Vec<String>) {
        let is_script = target.kind == TargetKind::CustomBuild;
        if has(&self.failed, package, target, tests) {
            return (WhyNotIndexed::DoesNotCompile, Vec::new());
        }
        if is_script && self.run.without_scripts {
            return (WhyNotIndexed::LeftOut, Vec::new());
        }
        if self.is_of_another(id, package, target, tests) {
            return (WhyNotIndexed::OtherPackage, Vec::new());
        }
        let causes = self.causes_of(id, package, target, tests);
        if causes.is_empty() {
            let is_left_out = self.run.is_told || target.kind == TargetKind::Test && !target.test;
            return (if is_left_out { WhyNotIndexed::LeftOut } else { WhyNotIndexed::Unknown }, Vec::new());
        }
        // A library that uses a crate for another platform was compiled without it, and that is why it failed. What else failed
        // can be mended.
        let (mut absent, mut broken, mut is_script) = (Vec::new(), Vec::new(), true);
        for (id, of_script) in causes {
            let crates = if of_script { Vec::new() } else { self.stand_ins_of(id) };
            if crates.is_empty() {
                broken.push(id);
                is_script &= of_script;
            }
            absent.extend(crates);
        }
        let named = |ids: Vec<&str>| BTreeSet::from_iter(ids.into_iter().filter_map(|id| Some(self.run.graph.nodes.get(id)?.name.clone()))).into_iter().collect();
        match (broken.is_empty(), is_script) {
            (true, _) => (WhyNotIndexed::Platform, named(absent)),
            (_, true) => (WhyNotIndexed::BuildScript, named(broken)),
            _ => (WhyNotIndexed::Dependency, named(broken)),
        }
    }

    /// Whether the index is of another package, which does not need the target.
    fn is_of_another(&self, id: &str, package: &ResolvedPackageNode, target: &PackageTarget, tests: bool) -> bool {
        let is_used = || self.run.graph.active_ids.contains(id) && !tests && matches!(target.kind, TargetKind::Lib | TargetKind::CustomBuild);
        self.run.package.is_some_and(|spec| !package.is(spec)) && !is_used()
    }

    /// What keeps the target from being compiled.
    fn causes_of(&self, id: &'a str, package: &'a ResolvedPackageNode, target: &PackageTarget, tests: bool) -> BTreeSet<Cause<'a>> {
        let mut causes = BTreeSet::new();
        let of_all = |dependencies: &'a [String]| dependencies.iter().flat_map(|dependency| self.of_library(dependency)).collect::<BTreeSet<_>>();
        if target.kind == TargetKind::CustomBuild {
            causes.extend(of_all(&package.build_deps));
            // Mitts does not compile a script that nothing would run.
            if causes.is_empty() && !self.run.is_told {
                causes.extend(of_all(&package.normal_or_build_deps));
            }
            return causes;
        }
        if target.kind != TargetKind::Lib {
            causes.extend(self.of_library(id));
        }
        let has_dev = tests || matches!(target.kind, TargetKind::Test | TargetKind::Bench | TargetKind::Example);
        causes.extend(of_all(if has_dev { &package.all_deps } else { &package.normal_or_build_deps }));
        if (causes.is_empty() || self.has_failed(package, true)) && self.has_failed_script(id, package) {
            causes.insert((id, true));
        }
        causes
    }

    /// What keeps the library of the package `id` from being compiled: itself when it has the errors, and nothing when it compiled.
    fn of_library(&self, id: &'a str) -> BTreeSet<Cause<'a>> {
        if let Some(known) = self.causes.borrow().get(id) {
            return known.clone();
        }
        let Some(package) = self.run.graph.nodes.get(id) else { return BTreeSet::new() };
        // Known already when it is asked for again below, which a graph that Cargo made does not come to.
        self.causes.borrow_mut().insert(id, BTreeSet::new());
        let mut causes = BTreeSet::new();
        if self.has_failed(package, false) {
            causes.insert((id, false));
        } else {
            causes.extend(package.normal_or_build_deps.iter().flat_map(|dependency| self.of_library(dependency)));
            if self.has_failed(package, true) || causes.is_empty() && self.has_failed_script(id, package) {
                causes.insert((id, true));
            }
            let is_library = |target: &&PackageTarget| target.kind == TargetKind::Lib;
            if causes.is_empty() && package.targets.iter().find(is_library).is_some_and(|library| !has(self.indexed, package, library, false)) {
                causes.insert((id, false));
            }
        }
        self.causes.borrow_mut().insert(id, causes.clone());
        causes
    }

    /// Whether the library of `package` did not compile, or its build script.
    fn has_failed(&self, package: &ResolvedPackageNode, script: bool) -> bool {
        let is_script = |name: &str| name.starts_with("build_script_");
        self.failed
            .iter()
            .any(|failed| failed.package == package.manifest_dir && !failed.tests && is_script(&failed.name) == script && (script || self.is_library(package, failed)))
    }

    /// Whether `failed` is the library of `package`. Of a dependency nothing else is compiled.
    fn is_library(&self, package: &ResolvedPackageNode, failed: &Crate) -> bool {
        let root = package.targets.iter().find(|target| target.kind == TargetKind::Lib).map(|library| canonical(&library.src));
        root.map_or(!package.is_workspace_member, |root| root == failed.root)
    }

    /// Whether the build script of the package `id` did not compile, or did not run to its end.
    fn has_failed_script(&self, id: &str, package: &ResolvedPackageNode) -> bool {
        self.run.failed_scripts.contains(id) || self.has_failed(package, true)
    }

    /// The ids of the crates that do not build on this platform and that the package `id` names.
    fn stand_ins_of(&self, id: &str) -> Vec<&'a str> {
        let nodes = &self.run.graph.nodes;
        let dependencies = nodes.get(id).into_iter().flat_map(|package| &package.normal_or_build_deps).filter_map(|id| nodes.get(id));
        dependencies.filter(|package| self.run.stand_ins.contains(&package.crate_name)).map(|package| package.id.as_str()).collect()
    }
}

#[cfg(test)]
#[path = "not_indexed_tests.rs"]
mod tests;
