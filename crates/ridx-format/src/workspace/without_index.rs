/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where the code is that an index does not have although a target of the workspace compiles it ([`NotIndexed`]). A request that changes
//! an item has to look there: the index knows no use in it.

use super::cargo_targets::{cached_cargo_metadata, find_manifest_path};
use super::{NotIndexed, WorkspaceIndex};
use crate::paths::canonicalize_best_effort;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A package of the workspace as `cargo metadata` has it.
struct Member {
    name: String,
    dir: PathBuf,
    /// Its targets: the name, the kinds and the root file.
    targets: Vec<(String, Vec<String>, PathBuf)>,
    /// The names of the packages that it uses.
    uses: Vec<String>,
}

/// How many files and folders are looked at below the roots of targets, for what no text names.
const MAX_BELOW: usize = 50_000;

/// The code of targets without an index.
pub struct WithoutIndex<'w> {
    /// The packages of the workspace: a file is of the innermost.
    dirs: Vec<PathBuf>,
    targets: Vec<Target<'w>>,
}

/// A target without an index.
struct Target<'w> {
    of: &'w NotIndexed,
    /// The directory of its package.
    package: PathBuf,
    root: PathBuf,
    /// The files that its texts name, without links.
    declared: BTreeSet<PathBuf>,
}

impl Target<'_> {
    /// Whether it may have `file`, a path without links that is in `package`. The folder of its root tells of a module that its texts do
    /// not name, as one from a macro is. Beside a build script is the whole package: only the files next to it count.
    fn may_have(&self, file: &Path, package: Option<&PathBuf>) -> bool {
        let is_beside = || match self.of.kind == "custom-build" {
            true => file.parent() == self.root.parent(),
            false => self.root.parent().is_some_and(|dir| file.starts_with(dir)),
        };
        self.declared.contains(file) || (package == Some(&self.package) && is_beside())
    }
}

fn members(meta: &Value) -> Vec<Member> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let all = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let member = |package: &Value| {
        let dir = canonicalize_best_effort(Path::new(package["manifest_path"].as_str()?).parent()?);
        let target = |target: &Value| (text(&target["name"]), all(&target["kind"]).iter().map(text).collect(), canonicalize_best_effort(Path::new(&text(&target["src_path"]))));
        Some(Member {
            name: text(&package["name"]),
            dir,
            targets: all(&package["targets"]).iter().map(target).collect(),
            uses: all(&package["dependencies"]).iter().map(|dependency| text(&dependency["name"])).collect(),
        })
    };
    // Without the dependencies outside, these are the members.
    all(&meta["packages"]).iter().filter_map(member).collect()
}

/// The names of the packages that `package` can use, and its own.
fn used_by<'m>(members: &'m [Member], package: &'m Member) -> BTreeSet<&'m str> {
    let (mut used, mut left) = (BTreeSet::from([package.name.as_str()]), vec![package]);
    while let Some(package) = left.pop() {
        for name in &package.uses {
            left.extend(members.iter().find(|member| member.name == *name).filter(|member| used.insert(&member.name)));
        }
    }
    used
}

impl WorkspaceIndex {
    /// The targets without an index that can use an item of one of `crates`, by the names that paths have for them. `declared` answers
    /// which files the texts of a crate name, by its root.
    pub fn without_index(&self, crates: &[&str], declared: impl Fn(&Path) -> BTreeSet<PathBuf>) -> WithoutIndex<'_> {
        let missing = self.not_indexed().unwrap_or_default();
        let meta = (!missing.is_empty()).then(|| cached_cargo_metadata(&find_manifest_path(self)?)).flatten();
        let members = meta.as_ref().map(members).unwrap_or_default();
        let has_item = |member: &Member| member.targets.iter().any(|(name, ..)| crates.contains(&name.replace('-', "_").as_str()));
        let owners: BTreeSet<&str> = members.iter().filter(|member| has_item(member)).map(|member| member.name.as_str()).collect();
        let mut targets = Vec::new();
        for member in members.iter().filter(|member| missing.iter().any(|of| of.package == member.name) && !used_by(&members, member).is_disjoint(&owners)) {
            for of in missing.iter().filter(|of| of.package == member.name) {
                let is_it = |kinds: &[String]| kinds.contains(&of.kind) || (of.kind == "lib" && kinds.iter().any(|kind| kind.contains("lib") || kind == "proc-macro"));
                let root = member.targets.iter().find(|(name, kinds, _)| *name == of.target && is_it(kinds)).map(|(.., root)| root.clone());
                targets.extend(root.map(|root| Target { of, package: member.dir.clone(), declared: declared(&root), root }));
            }
        }
        WithoutIndex { dirs: members.into_iter().map(|member| member.dir).collect(), targets }
    }
}

impl<'w> WithoutIndex<'w> {
    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }

    /// The ones that may compile code of `file`: when the index has the file, code that only the unit tests of its crate have.
    pub fn targets_of(&self, file: &Path, is_indexed: bool) -> Vec<&'w NotIndexed> {
        let file = canonicalize_best_effort(file);
        let package = self.dirs.iter().filter(|dir| file.starts_with(dir)).max_by_key(|dir| dir.as_os_str().len());
        self.targets.iter().filter(|target| (target.of.tests || !is_indexed) && target.may_have(&file, package)).map(|target| target.of).collect()
    }

    /// The sources that they may have, each once and without links: and whether these are all, or there is too much below their roots.
    pub fn files(&self) -> (BTreeSet<PathBuf>, bool) {
        let sources = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).collect::<Vec<_>>();
        let is_source = |path: &Path| path.extension().is_some_and(|extension| extension == "rs");
        let mut files = BTreeSet::new();
        let mut dirs: Vec<PathBuf> = Vec::new();
        for target in &self.targets {
            files.extend(target.declared.iter().cloned());
            let Some(dir) = target.root.parent() else { continue };
            match target.of.kind == "custom-build" {
                true => files.extend(sources(dir).iter().filter(|path| is_source(path)).map(|path| canonicalize_best_effort(path))),
                false => dirs.push(dir.to_path_buf()),
            }
        }
        let mut seen = BTreeSet::new();
        while let Some(dir) = dirs.pop() {
            if !seen.insert(dir.clone()) {
                continue;
            }
            if seen.len() + files.len() > MAX_BELOW {
                return (files, false);
            }
            for path in sources(&dir) {
                let is_hidden = path.file_name().is_some_and(|name| name.to_string_lossy().starts_with('.') || name == "target");
                if path.is_dir() && !is_hidden && !path.join("Cargo.toml").is_file() && !path.join("CACHEDIR.TAG").is_file() {
                    dirs.push(canonicalize_best_effort(&path));
                } else if is_source(&path) {
                    files.insert(canonicalize_best_effort(&path));
                }
            }
        }
        (files, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WhyNotIndexed;

    #[test]
    fn a_file_is_of_the_targets_beside_its_root() {
        let of = |target: &str, kind: &str, tests: bool| NotIndexed {
            package: "b".into(),
            target: target.into(),
            kind: kind.into(),
            tests,
            reason: WhyNotIndexed::Dependency,
            needs: vec![],
        };
        let (unit_tests, all, script) = (of("b", "lib", true), of("all", "test", false), of("build", "custom-build", false));
        // On Windows it gets a drive.
        let dir = canonicalize_best_effort(Path::new("/no/ws/b"));
        let target = |of, root: &str, declared: &str| Target { of, package: dir.clone(), root: dir.join(root), declared: BTreeSet::from([dir.join(declared)]) };
        let targets = [(&unit_tests, "src/lib.rs", "src/lib.rs"), (&all, "tests/all.rs", "shared/all.rs"), (&script, "build.rs", "parts/mod.rs")];
        let targets = targets.map(|(of, root, declared)| target(of, root, declared)).into();
        let without = WithoutIndex { dirs: vec![dir.parent().unwrap().into(), dir.clone(), dir.join("src/nested")], targets };
        let names = |file: &str, is_indexed: bool| without.targets_of(&dir.join(file), is_indexed).iter().map(|of| of.target.as_str()).collect::<Vec<_>>();
        assert_eq!((names("src/more.rs", false), names("src/lib.rs", true)), (vec!["b"], vec!["b"]));
        assert_eq!((names("tests/common/mod.rs", false), names("tests/all.rs", true)), (vec!["all"], vec![]));
        assert_eq!((names("build.rs", false), names("helper.rs", false), names("benches/speed.rs", false)), (vec!["build"], vec!["build"], vec![]));
        assert_eq!((names("shared/all.rs", false), names("parts/mod.rs", false), names("parts/other.rs", false)), (vec!["all"], vec!["build"], vec![]));
        assert_eq!(names("src/nested/src/lib.rs", false), Vec::<&str>::new());
    }

    #[test]
    fn a_package_uses_what_its_dependencies_use() {
        let package = |name: &str, uses: &[&str]| {
            let dependencies: Vec<Value> = uses.iter().map(|name| serde_json::json!({ "name": name })).collect();
            serde_json::json!({ "name": name, "manifest_path": format!("/no/ws/{name}/Cargo.toml"), "dependencies": dependencies,
                "targets": [{ "name": name, "kind": ["lib"], "src_path": format!("/no/ws/{name}/src/lib.rs") }] })
        };
        let meta = serde_json::json!({ "packages": [package("low", &["serde"]), package("mid", &["low"]), package("top", &["mid"]), package("side", &["low"])] });
        let members = members(&meta);
        let used = |name: &str| Vec::from_iter(used_by(&members, members.iter().find(|member| member.name == name).unwrap()));
        assert_eq!((used("top"), used("side"), used("low")), (vec!["low", "mid", "top"], vec!["low", "side"], vec!["low"]));
    }
}
