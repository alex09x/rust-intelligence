/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The crates that a file can name, each by the name its package has for it: `serde1` for the dependency
//! `serde1 = { package = "serde", version = "1" }`.

use super::{WorkspaceIndex, WorkspaceSymbol};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The crates that the units with one file link.
#[derive(Debug, Default)]
pub struct LinkedCrates<'a> {
    names: HashSet<&'a str>,
    /// The name of each unit.
    by_unit: HashMap<&'a str, &'a str>,
    /// The names of each crate, with the root of its sources where the index has the unit. Two versions of a crate differ in
    /// it, while a library compiled for its own tests or with other features is the same.
    by_crate: HashMap<&'a str, Vec<(Option<&'a Path>, &'a str)>>,
}

impl<'a> LinkedCrates<'a> {
    /// Whether a path can start with `name`.
    pub fn has(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    /// What a path to `item` of another crate starts with; `None` when the crate is not linked.
    pub fn name_for(&self, item: &WorkspaceSymbol<'_>) -> Option<&'a str> {
        let of_unit = item.unit_key.and_then(|unit| self.by_unit.get(unit));
        of_unit.copied().or_else(|| {
            let same = |root: &Option<&Path>| root.is_none() || item.source_root.is_none() || *root == item.source_root;
            self.by_crate.get(item.crate_name)?.iter().find(|(root, _)| same(root)).map(|(_, name)| *name)
        })
    }
}

impl WorkspaceIndex {
    /// The crates that any unit with `file` links: for the tests in it, the dev-dependencies too. `None` when no unit of the
    /// index is known to link any, or none has the file.
    pub fn crates_linked_from(&self, file: &str) -> Option<LinkedCrates<'_>> {
        let units = self.reader_indices_for_file(file);
        if units.is_empty() || self.reader_extern_units.iter().all(HashMap::is_empty) {
            return None;
        }
        let mut linked = LinkedCrates::default();
        for externs in units.into_iter().filter_map(|idx| self.reader_extern_units.get(idx)) {
            // Beside each name of the text stands the file of the library, which has the crate's own name: `serde-0a1b`.
            let externs = externs.iter().map(|(name, unit)| (name.as_str(), unit.as_str()));
            let (files, mut names): (Vec<_>, Vec<_>) = externs.partition(|(name, _)| name.contains('-'));
            let crates: HashMap<&str, &str> = files.into_iter().filter_map(|(file, unit)| Some((unit, file.split_once('-')?.0))).collect();
            names.sort_unstable();
            for (name, unit) in names {
                let reader = self.readers_for_unit_fast(unit).first().copied();
                let krate = crates.get(unit).copied().or_else(|| Some(self.readers[reader?].crate_name())).unwrap_or(name);
                let root = reader.and_then(|idx| self.source_roots.get(idx)?.as_deref().or(self.workspace_root.as_deref()));
                linked.names.insert(name);
                linked.by_unit.entry(unit).or_insert(name);
                let of_crate = linked.by_crate.entry(krate).or_default();
                if !of_crate.contains(&(root, name)) {
                    of_crate.push((root, name));
                }
            }
        }
        Some(linked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer::IndexWriter;
    use crate::{DefKind, Span};
    use std::fs::File;
    use std::path::PathBuf;

    /// A workspace of units, each with its crate, its sources and its key.
    fn workspace(units: &[(&str, &str, &str)]) -> (tempfile::TempDir, WorkspaceIndex) {
        let dir = tempfile::tempdir().unwrap();
        let shards: Vec<PathBuf> = units.iter().map(|(_, _, unit)| dir.path().join(format!("{unit}.ridx"))).collect();
        for (shard, (krate, ..)) in shards.iter().zip(units) {
            IndexWriter::new(*krate, "0.1.0").write_to(&mut File::create(shard).unwrap()).unwrap();
        }
        let info = shards.iter().zip(units).map(|(shard, (_, root, unit))| (shard, Some(PathBuf::from(root)), Some(unit.to_string()), HashMap::new()));
        let ws = crate::workspace::routing_tests::build_mock_workspace(info.collect(), PathBuf::from("/repo"));
        (dir, ws)
    }

    fn links(externs: &[(&str, &str)]) -> HashMap<String, String> {
        externs.iter().map(|(name, unit)| (name.to_string(), unit.to_string())).collect()
    }

    fn item<'a>(crate_name: &'a str, root: &'a str, unit: &'a str) -> WorkspaceSymbol<'a> {
        let span = Span::new(0, 1, 1, 1, 1);
        let (source_root, unit_key) = (Some(Path::new(root)), Some(unit));
        WorkspaceSymbol {
            crate_name,
            name: "Item",
            path: "Item",
            kind: DefKind::Struct,
            file: "src/lib.rs",
            span,
            signature: None,
            is_macro_expansion: false,
            source_root,
            unit_key,
        }
    }

    /// A file sees the crates that its library or the tests of it link. A crate without dependencies sees none, which is
    /// not the same as an index that does not tell.
    #[test]
    fn a_file_names_the_crates_its_units_link() {
        let (_dir, mut ws) = workspace(&[("app", "/repo/app", "app-lib"), ("app", "/repo/app", "app-test"), ("bare", "/repo/bare", "bare-lib")]);
        let linked = |ws: &WorkspaceIndex, file: &str| {
            let linked = ws.crates_linked_from(file)?;
            Some(["serde", "serde-1", "tempfile"].into_iter().filter(|name| linked.has(name)).collect::<Vec<_>>())
        };
        assert_eq!(linked(&ws, "/repo/app/src/lib.rs"), None, "no unit of the index tells what it links");

        let serde = [("serde", "u1"), ("serde-1", "u1")];
        ws.reader_extern_units = vec![links(&serde), links(&[serde[0], serde[1], ("tempfile", "u2")]), links(&[])];
        assert_eq!(linked(&ws, "/repo/app/src/lib.rs"), Some(vec!["serde", "tempfile"]));
        assert_eq!(linked(&ws, "/repo/bare/src/lib.rs"), Some(vec![]));
        assert_eq!(linked(&ws, "/elsewhere/src/lib.rs"), None, "a file of no unit");
    }

    /// Nothing of a crate that a package uses under another name was offered.
    #[test]
    fn a_crate_goes_by_the_name_the_package_has_for_it() {
        let units = [("app", "/repo/app", "app-lib"), ("rand", "/deps/rand-0.8", "r8"), ("rand", "/deps/rand-0.8", "r8-std"), ("rand", "/deps/rand-0.9", "r9")];
        let (_dir, mut ws) = workspace(&units);
        let app = |externs: &[(&str, &str)]| vec![links(externs), links(&[]), links(&[]), links(&[])];
        let name_for = |ws: &WorkspaceIndex, item: WorkspaceSymbol<'_>| ws.crates_linked_from("/repo/app/src/lib.rs").unwrap().name_for(&item).map(str::to_string);

        ws.reader_extern_units = app(&[("rand", "r8"), ("rand-1", "r8"), ("rand09", "r9"), ("rand-2", "r9")]);
        assert_eq!(name_for(&ws, item("rand", "/deps/rand-0.8", "r8")).as_deref(), Some("rand"));
        assert_eq!(name_for(&ws, item("rand", "/deps/rand-0.8", "r8-std")).as_deref(), Some("rand"), "compiled with other features");
        assert_eq!(name_for(&ws, item("rand", "/deps/rand-0.9", "r9")).as_deref(), Some("rand09"));
        assert_eq!(name_for(&ws, item("rand", "/deps/rand-0.7", "r7")), None, "a version that another crate links");
        assert_eq!(name_for(&ws, item("rand09", "/repo/rand09", "own")), None, "a crate that has the name elsewhere");
        assert_eq!(name_for(&ws, item("log", "/deps/log", "log")), None);

        // A unit kept from an earlier run links units that the index has no more: the file tells the crate.
        ws.reader_extern_units = app(&[("random", "gone"), ("rand-3", "gone")]);
        assert_eq!(name_for(&ws, item("rand", "/deps/rand-0.8", "r8")).as_deref(), Some("random"));
        assert_eq!(name_for(&ws, item("random", "/repo/random", "own")), None);
    }
}
