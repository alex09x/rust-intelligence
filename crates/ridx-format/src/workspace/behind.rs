/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The code of the workspace that is newer than its index. A crate keeps its last index while one that it needs does not compile, and a new one
//! is in no index until a run comes to it.

use super::cargo_targets::{cargo_metadata_now, find_manifest_path};
use super::without_index::{in_tests, members, CrateByText, Lacks, Member};
use super::WorkspaceIndex;
use crate::fnv1a_64;
use crate::paths::canonicalize_cached;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The kind of a target as [`super::NotIndexed`] has it.
fn kind_of(kinds: &[String]) -> &str {
    match kinds.first().map_or("", String::as_str) {
        kind if kind.contains("lib") || kind == "proc-macro" => "lib",
        kind => kind,
    }
}

fn entries(folder: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path())
}

/// The folders that the strings with a `*` in `manifest`, that of the workspace in `root`, can stand for, as in `members = ["tools/*"]`. They can be more.
fn folders_by_pattern(root: &Path, manifest: &str) -> Vec<PathBuf> {
    let patterns = manifest.split(['"', '\'']).filter(|text| text.contains('*') && !text.contains(char::is_whitespace));
    let folders = |pattern: &str| {
        pattern.split('/').fold(vec![root.to_path_buf()], |folders, part| match part.contains('*') {
            true => folders.iter().flat_map(|folder| entries(folder)).collect(),
            false => folders.iter().map(|folder| folder.join(part)).collect(),
        })
    };
    patterns.flat_map(folders).collect()
}

impl WorkspaceIndex {
    fn members(&self) -> Vec<Member> {
        find_manifest_path(self).and_then(|manifest| cargo_metadata_now(&manifest)).as_ref().map(members).unwrap_or_default()
    }

    /// The units of the workspace by the file that the crate of each starts in.
    fn units_by_root(&self) -> BTreeMap<PathBuf, Vec<usize>> {
        let mut found: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
        for unit in (0..self.readers.len()).filter(|&unit| !self.is_reader_external(unit)) {
            if let Some(root) = self.crate_root(unit) {
                found.entry(canonicalize_cached(&root.resolved_path())).or_default().push(unit);
            }
        }
        found
    }

    /// Whether the code of `units`, those of a crate, can name one of `names` that it could not when it was indexed.
    fn has_new_name<'n>(&self, units: &[usize], mut names: impl Iterator<Item = &'n String>) -> bool {
        names.any(|name| !units.iter().any(|&unit| self.extern_units_at(unit).is_some_and(|known| known.contains_key(name))))
    }

    /// The crates whose code can name crates of the workspace that it could not when it was indexed, and those of packages that are new: neither
    /// the index nor its list of what it lacks has these.
    pub fn crates_behind(&self) -> Vec<CrateByText> {
        // An index that does not tell what it lacks does not tell what is new either.
        let Some(missing) = self.not_indexed().filter(|_| !self.has_names_of_now()) else { return Vec::new() };
        let (members, units) = (self.members(), self.units_by_root());
        let packages: BTreeSet<PathBuf> = units.values().flatten().filter_map(|&unit| self.source_root_at(unit)).map(canonicalize_cached).collect();
        let mut found: Vec<CrateByText> = Vec::new();
        for member in &members {
            let is_new = !packages.contains(&member.dir) && !missing.iter().any(|of| of.package == member.name);
            for (name, kinds, root) in &member.targets {
                let kind = kind_of(kinds);
                let is_listed = missing.iter().any(|of| of.package == member.name && member.root_of(&of.target, &of.kind) == Some(root));
                if is_listed || found.iter().any(|known| known.root == *root) {
                    continue;
                }
                let names = self.named_in(member, &members, (kind, true));
                let outside = member.named_outside(&members, &names);
                let lacks = match units.get(root) {
                    Some(units) if self.has_new_name(units, names.keys().filter(|name| !outside.contains(*name))) => Lacks::Changes,
                    None if is_new => Lacks::All,
                    _ => continue,
                };
                let (name, package) = (name.replace('-', "_"), member.dir.clone());
                found.push(CrateByText { name, package, root: root.clone(), lacks, names, outside, in_tests: in_tests(kind) });
            }
        }
        found
    }

    /// Whether the names that code has for other crates are those that it was compiled with, by the manifests alone: they are the same, and no package is new
    /// or gone. `false` when they do not tell.
    pub fn has_names_of_now(&self) -> bool {
        let Some((hashes, root)) = self.compiled_with.as_ref().zip(self.workspace_root().map(canonicalize_cached)) else { return false };
        let is_same = |file: &Path| {
            let recorded = file.strip_prefix(&root).ok().and_then(|below| hashes.get(&below.to_string_lossy().replace('\\', "/")));
            std::fs::read(file).ok().map(|text| fnv1a_64(&text)).as_ref() == recorded
        };
        let manifests: BTreeSet<PathBuf> = self.manifests().into_iter().map(|(manifest, _)| manifest).collect();
        let configs = ["Cargo.lock", ".cargo/config", ".cargo/config.toml"].map(|config| root.join(config));
        self.own_packages().iter().all(|package| manifests.contains(&package.join("Cargo.toml"))) && manifests.iter().chain(&configs).all(|file| is_same(file))
    }

    /// The folders of the packages that the index has units of, but for those outside the workspace.
    fn own_packages(&self) -> BTreeSet<PathBuf> {
        let own = (0..self.readers.len()).filter(|&unit| !self.is_reader_external(unit)).filter_map(|unit| self.source_root_at(unit));
        own.map(canonicalize_cached).collect()
    }

    /// The manifests that tell what code can name, each with when it was written: those of the packages that the index has, those in the folders beside and
    /// in those that a pattern of the workspace names, where a new package can be, and the two of the workspace.
    pub fn manifests(&self) -> Vec<(PathBuf, Option<SystemTime>)> {
        let Some(root) = self.workspace_root().map(canonicalize_cached) else { return Vec::new() };
        let mut folders = self.own_packages();
        let around: BTreeSet<PathBuf> = folders.iter().filter_map(|package| package.parent()).filter(|folder| folder.starts_with(&root)).map(Path::to_path_buf).collect();
        folders.extend(around.iter().flat_map(|folder| entries(folder)));
        folders.extend(std::fs::read_to_string(root.join("Cargo.toml")).iter().flat_map(|manifest| folders_by_pattern(&root, manifest)));
        folders.insert(root.clone());
        let all = folders.into_iter().map(|folder| folder.join("Cargo.toml")).chain([root.join("Cargo.lock")]);
        all.filter_map(|manifest| Some((std::fs::metadata(&manifest).ok()?.modified().ok(), manifest))).map(|(at, manifest)| (manifest, at)).collect()
    }

    /// The targets with a unit that `is_it` holds for: the package, the name and the kind of each, as in the list of those without an index.
    pub fn targets_with(&self, is_it: impl Fn(usize) -> bool) -> Vec<Value> {
        let mut units = self.units_by_root();
        units.retain(|_, units| units.iter().any(|&unit| is_it(unit)));
        if units.is_empty() {
            return Vec::new();
        }
        let of_member = |member: &Member| {
            let own = member.targets.iter().filter(|(.., root)| units.contains_key(root));
            own.map(|(name, kinds, _)| json!({ "package": member.name, "target": name, "kind": kind_of(kinds) })).collect::<Vec<_>>()
        };
        self.members().iter().flat_map(of_member).collect()
    }
}
