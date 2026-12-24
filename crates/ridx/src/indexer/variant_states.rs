/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which of the earlier variants had a package as it is now. After a switch of the branch and back several of them have its
//! text. One may have it compiled against another text of a crate it uses: a method was among the uses of the one it stood
//! for then. And each has it under the name that Cargo gave it there (see `cargo_units`). Where its manifest, its features
//! and all that it depends on were as they are now, Cargo finds it compiled under that name. Taken from another one it would
//! have to be compiled again to be indexed as it is here.

use super::direct::config::compute_workspace_config_hashes;
use super::driver::canonical;
use super::feature_graph::{ResolvedFeatureGraph, ResolvedPackageNode};
use super::feature_seed::{is_of_this_build, sidecar_matches_node, variant_node_feature_state, SourceHashes};
use ridx_format::VariantManifest;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The files that every package of a workspace is compiled by.
const OF_ALL: [&str; 5] = ["Cargo.toml", "rust-toolchain", "rust-toolchain.toml", ".cargo/config", ".cargo/config.toml"];

/// The manifest of an earlier variant: what it says, and all of its text.
pub(super) type Earlier = (VariantManifest, Value);

/// A record of an earlier variant: the directory of the variant, the path of the record, and what it says.
pub(super) type Candidate = (PathBuf, PathBuf, Value);

/// How an earlier variant has a package, compared with how it is now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Fit {
    /// Whether it had the features it has now.
    pub(super) has_features: bool,
    /// Whether its index can be taken over.
    pub(super) is_same: bool,
    /// Whether it could if the file of the index were still there.
    pub(super) is_gone: bool,
}

/// The earlier variants that packages of a graph can be taken from.
pub(super) struct Variants<'a> {
    graph: &'a ResolvedFeatureGraph,
    manifests: HashMap<PathBuf, Earlier>,
    /// The records, by the directories of their packages.
    records: HashMap<PathBuf, Vec<Candidate>>,
    states: VariantStates,
    hashes: SourceHashes,
    fits: HashMap<(PathBuf, String), Fit>,
    /// The records compared with a package.
    pub(super) checks: usize,
}

impl<'a> Variants<'a> {
    pub(super) fn new(graph: &'a ResolvedFeatureGraph, manifests: HashMap<PathBuf, Earlier>, records: HashMap<PathBuf, Vec<Candidate>>) -> Self {
        let states = VariantStates::of(graph, &manifests);
        Self { graph, manifests, records, states, hashes: SourceHashes::default(), fits: HashMap::new(), checks: 0 }
    }

    /// The source files read for the comparison.
    pub(super) fn reads(&self) -> usize {
        self.hashes.reads
    }

    /// Those that have the package `node`, the closest to now first.
    pub(super) fn of(&self, node: &ResolvedPackageNode) -> Option<Vec<PathBuf>> {
        let mut variants: Vec<PathBuf> = Vec::new();
        for (variant, ..) in self.records.get(&node.manifest_dir)? {
            if !variants.contains(variant) {
                variants.push(variant.clone());
            }
        }
        variants.sort_by_key(|variant| self.states.distance(variant, &node.id));
        Some(variants)
    }

    /// The records that `variant` has of the package `node`.
    pub(super) fn group<'s>(&'s self, variant: &'s Path, node: &ResolvedPackageNode) -> impl Iterator<Item = &'s Candidate> {
        self.records.get(&node.manifest_dir).into_iter().flatten().filter(move |(of, ..)| of == variant)
    }

    /// How `variant` has the package `node`. Its records are compared once: a variant that did not match was compared again for
    /// each record it has (Bevy's root package: 1,391 times, hours of reading).
    pub(super) fn fit(&mut self, variant: &Path, node: &ResolvedPackageNode) -> Fit {
        let key = (variant.to_path_buf(), node.id.clone());
        if let Some(fit) = self.fits.get(&key) {
            return *fit;
        }
        let target = &self.graph.effective_target;
        let state = variant_node_feature_state(self.manifests.get(variant).map(|(manifest, _)| manifest), node, target, self.graph.host_triple.as_deref());
        let mut fit = Fit { has_features: state == Some(true), ..Fit::default() };
        if state != Some(false) {
            let mut group = self.records.get(&node.manifest_dir).into_iter().flatten().filter(|(of, ..)| of == variant);
            fit.is_same = group.clone().all(|(.., record)| {
                self.checks += 1;
                sidecar_matches_node(record, node, target, fit.has_features, &mut self.hashes)
            });
            fit.is_gone = !fit.is_same
                && group.any(|(.., record)| {
                    let file = record["object_path"].as_str().filter(|_| record["is_dependency"] == true && is_of_this_build(record, node, target, fit.has_features));
                    file.is_some_and(|file| !Path::new(file).is_file())
                });
        }
        self.fits.insert(key, fit);
        fit
    }

    /// The closest one that has the package `node` as it is now, and so each package of the workspace that it uses.
    pub(super) fn pick(&mut self, node: &ResolvedPackageNode) -> Option<PathBuf> {
        let graph = self.graph;
        let (mut used, mut seen) = (vec![node], HashSet::from([node.id.as_str()]));
        let mut next = 0;
        while let Some(package) = used.get(next).copied() {
            let deps = dependencies(package).iter().filter(|dep| !seen.contains(dep.as_str())).filter_map(|dep| graph.nodes.get(dep));
            let deps: Vec<&ResolvedPackageNode> = deps.collect();
            used.extend(deps.into_iter().filter(|dep| seen.insert(dep.id.as_str())));
            next += 1;
        }
        used.retain(|package| package.is_workspace_member);
        self.of(node)?.into_iter().find(|variant| used.iter().all(|package| self.group(variant, package).next().is_none() || self.fit(variant, package).is_same))
    }
}

/// The packages that `node` is compiled against, the tests of a member with it.
fn dependencies(node: &ResolvedPackageNode) -> &[String] {
    if node.is_workspace_member {
        &node.all_deps
    } else {
        &node.normal_or_build_deps
    }
}

/// What differs in each of the earlier variants from now, except for the text of the packages.
#[derive(Default)]
struct VariantStates {
    /// The ids of the packages that were otherwise, or used one that was.
    others: HashMap<PathBuf, HashSet<String>>,
    /// Whether one of the files for all was otherwise, and whether the lock was.
    files: HashMap<PathBuf, (bool, bool)>,
}

impl VariantStates {
    /// Of `variants`, compared with the packages of `graph`.
    fn of(graph: &ResolvedFeatureGraph, variants: &HashMap<PathBuf, Earlier>) -> Self {
        let root = variants.values().find_map(|(_, text)| text["workspace_root"].as_str()).map(PathBuf::from);
        let Some(root) = root.filter(|_| variants.len() > 1) else { return Self::default() };
        let now = compute_workspace_config_hashes(&root);
        let nodes = || graph.active_ids.iter().filter_map(|id| graph.nodes.get(id));
        let mut users: HashMap<&str, Vec<&str>> = HashMap::new();
        for node in nodes() {
            for dep in dependencies(node) {
                users.entry(dep).or_default().push(&node.id);
            }
        }
        let manifest_of = |node: &ResolvedPackageNode| {
            let dir = canonical(&node.manifest_dir)?;
            Some(dir.strip_prefix(&root).ok()?.join("Cargo.toml").to_string_lossy().replace('\\', "/"))
        };
        let manifests: HashMap<&str, Option<String>> = nodes().filter(|node| node.is_workspace_member).map(|node| (node.id.as_str(), manifest_of(node))).collect();

        let mut states = Self::default();
        for (dir, (variant, text)) in variants {
            let is_same = |file: &str| text["config_hashes"][file].as_u64() == now.get(file).copied();
            let is_as_now = |node: &ResolvedPackageNode| {
                manifests.get(node.id.as_str()).is_none_or(|manifest| manifest.as_deref().is_some_and(is_same))
                    && variant_node_feature_state(Some(variant), node, &graph.effective_target, graph.host_triple.as_deref()) == Some(true)
            };
            let mut queue: Vec<&str> = nodes().filter(|node| !is_as_now(node)).map(|node| node.id.as_str()).collect();
            let mut others: HashSet<String> = queue.iter().map(|id| id.to_string()).collect();
            while let Some(id) = queue.pop() {
                queue.extend(users.get(id).into_iter().flatten().filter(|user| others.insert(user.to_string())));
            }
            states.others.insert(dir.clone(), others);
            states.files.insert(dir.clone(), (!OF_ALL.iter().all(|file| is_same(file)), !is_same("Cargo.lock")));
        }
        states
    }

    /// Orders the variants for the package `id`: the smaller, the more was as it is now.
    fn distance(&self, variant: &Path, id: &str) -> (bool, bool, bool) {
        let (all, lock) = self.files.get(variant).copied().unwrap_or_default();
        (self.others.get(variant).is_some_and(|others| others.contains(id)), all, lock)
    }
}

#[cfg(test)]
#[path = "variant_states_tests.rs"]
mod tests;
