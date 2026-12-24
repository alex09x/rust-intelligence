/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which shards a shard reaches through the libraries it names. References and renames read only those that reach the crate
//! of the item: a crate can use it through others, by a re-export or the type of a field, however many are between them.

use super::unit_match::{ReachableCache, UnitMatchIndex};
use super::{TargetKind, WorkspaceIndex};
use std::collections::{HashMap, HashSet};

/// Finds the shards of the libraries that a shard names.
pub(crate) struct Links<'a> {
    pub(crate) by_unit: &'a HashMap<String, Vec<usize>>,
    pub(crate) by_crate: &'a HashMap<String, Vec<usize>>,
    /// How many versions of each crate the index has.
    pub(crate) versions: &'a HashMap<String, usize>,
    /// What each shard is of, a library or another target.
    pub(crate) kinds: &'a [Option<TargetKind>],
}

impl Links<'_> {
    /// The shards that `externs` and `dependencies` lead to. A library compiled again can have another key, and a unit that
    /// was not compiled since names the one before. It is found by its name then, when the index has one version of it.
    fn of(&self, externs: Option<&HashMap<String, String>>, dependencies: Option<&Vec<String>>) -> Vec<usize> {
        let externs = || externs.into_iter().flatten().map(|(name, unit)| (name.as_str(), unit.as_str()));
        let units = externs().map(|(_, unit)| unit).chain(dependencies.into_iter().flatten().map(String::as_str));
        let mut readers: Vec<usize> = units.filter_map(|unit| self.by_unit.get(unit)).flatten().copied().collect();
        let gone: Vec<(&str, &str)> = externs().filter(|(_, unit)| !self.by_unit.contains_key(*unit)).collect();
        for (name, unit) in &gone {
            // The file of a library has the name of its crate: `low-0bb668705afe59d6`. In the text it can have another.
            let krate = match name.split_once('-') {
                Some((krate, _)) => krate,
                None if gone.iter().any(|(file, of)| of == unit && file.contains('-')) => continue,
                None => name,
            };
            if self.versions.get(krate).is_none_or(|versions| *versions == 1) {
                let is_library = |reader: &&usize| self.kinds.get(**reader).copied().flatten().is_none_or(|kind| kind.is_lib());
                readers.extend(self.by_crate.get(krate).into_iter().flatten().filter(is_library));
            }
        }
        readers.sort_unstable();
        readers.dedup();
        readers
    }
}

impl UnitMatchIndex {
    pub(crate) fn links<'a>(&'a self, kinds: &'a [Option<TargetKind>]) -> Links<'a> {
        Links { by_unit: &self.unit_to_readers, by_crate: &self.crate_to_readers, versions: &self.crate_version_counts, kinds }
    }

    fn reachable_bits(&self, links: &Links, reader_extern_units: &[HashMap<String, String>], reader_dependencies: &[Vec<String>]) -> &ReachableCache {
        self.reachable_reader_bits.get_or_init(|| Self::compute_reachable_bits(self.resolved_uks.len(), links, reader_extern_units, reader_dependencies))
    }

    /// For each of the `n` shards a bit for every shard it reaches, itself among them.
    pub(crate) fn compute_reachable_bits(n: usize, links: &Links, reader_extern_units: &[HashMap<String, String>], reader_dependencies: &[Vec<String>]) -> ReachableCache {
        let count = |reader: usize| (reader_extern_units.get(reader).map_or(0, HashMap::len), reader_dependencies.get(reader).map_or(0, Vec::len));
        let linked: Vec<Vec<usize>> = (0..n).map(|reader| links.of(reader_extern_units.get(reader), reader_dependencies.get(reader))).collect();

        // The libraries of a shard come before it. What they reach is known then, and is not walked again.
        let (mut order, mut is_seen) = (Vec::with_capacity(n), vec![false; n]);
        for start in 0..n {
            let mut path = Vec::new();
            if !std::mem::replace(&mut is_seen[start], true) {
                path.push((start, 0));
            }
            while let Some((reader, next)) = path.last_mut() {
                let Some(&library) = linked[*reader].get(*next) else {
                    order.push(*reader);
                    path.pop();
                    continue;
                };
                *next += 1;
                if !std::mem::replace(&mut is_seen[library], true) {
                    path.push((library, 0));
                }
            }
        }

        let mut reached: Vec<Vec<u64>> = vec![Vec::new(); n];
        for start in order {
            let mut bits = vec![0u64; n.div_ceil(64)];
            bits[start >> 6] |= 1 << (start & 63);
            let mut left = vec![start];
            while let Some(reader) = left.pop() {
                for &library in &linked[reader] {
                    let (word, mask) = (library >> 6, 1u64 << (library & 63));
                    if bits[word] & mask != 0 {
                        continue;
                    }
                    bits[word] |= mask;
                    if reached[library].is_empty() {
                        left.push(library);
                    } else {
                        bits.iter_mut().zip(&reached[library]).for_each(|(bits, known)| *bits |= known);
                    }
                }
            }
            reached[start] = bits;
        }
        ((0..n).map(count).collect(), reached)
    }
}

impl WorkspaceIndex {
    /// Whether one of `source_readers` is `target_reader_idx`, or reaches it through the libraries it names.
    #[inline]
    pub fn is_reader_in_dep_graph(&self, source_readers: &[usize], target_reader_idx: usize) -> bool {
        if source_readers.contains(&target_reader_idx) {
            return true;
        }
        if self.unit_match.resolved_uks.len() == self.readers.len() {
            let links = self.unit_match.links(&self.target_kinds);
            let (counts, reached) = self.unit_match.reachable_bits(&links, &self.reader_extern_units, &self.reader_dependencies);
            let count = |reader: usize| (self.reader_extern_units.get(reader).map_or(0, HashMap::len), self.reader_dependencies.get(reader).map_or(0, Vec::len));
            if source_readers.iter().all(|&reader| counts.get(reader).copied() == Some(count(reader))) {
                let (word, mask) = (target_reader_idx >> 6, 1u64 << (target_reader_idx & 63));
                return source_readers.iter().filter_map(|&reader| reached.get(reader)?.get(word)).any(|bits| bits & mask != 0);
            }
        }
        self.walks_to(source_readers, target_reader_idx)
    }

    /// The same by the links as they are now, when they were changed after they were read.
    fn walks_to(&self, source_readers: &[usize], target: usize) -> bool {
        let key = self.unit_keys.get(target).and_then(|key| key.as_deref()).filter(|key| !key.is_empty());
        let Some(key) = key.or_else(|| self.readers.get(target).map(|reader| reader.unit_key()).filter(|key| !key.is_empty())) else { return false };
        let links = self.unit_match.links(&self.target_kinds);
        let (mut seen, mut left) = (HashSet::<usize>::from_iter(source_readers.iter().copied()), source_readers.to_vec());
        while let Some(reader) = left.pop() {
            let (externs, dependencies) = (self.reader_extern_units.get(reader), self.reader_dependencies.get(reader));
            if externs.is_some_and(|externs| externs.values().any(|unit| unit == key)) || dependencies.is_some_and(|dependencies| dependencies.iter().any(|unit| unit == key)) {
                return true;
            }
            left.extend(links.of(externs, dependencies).into_iter().filter(|library| seen.insert(*library)));
        }
        seen.contains(&target)
    }
}

#[cfg(test)]
#[path = "reachability_tests.rs"]
mod tests;
