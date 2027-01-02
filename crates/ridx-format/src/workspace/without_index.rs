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

use super::cargo_targets::{cargo_metadata_now, find_manifest_path};
use super::{NotIndexed, TargetKind, WorkspaceIndex};
use crate::paths::{canonicalize_best_effort, canonicalize_cached};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A package of the workspace as `cargo metadata` has it.
pub(super) struct Member {
    pub name: String,
    pub dir: PathBuf,
    /// Its targets: the name, the kinds and the root file.
    pub targets: Vec<(String, Vec<String>, PathBuf)>,
    uses: Vec<Dependency>,
}

/// A package that another one uses.
struct Dependency {
    package: String,
    /// The name that the code has for it, when its `Cargo.toml` gives it another one.
    rename: Option<String>,
    /// For which code it is: `None`, `dev` or `build`.
    kind: Option<String>,
    /// Its directory. `None` for one that is not in a folder of this machine: it can have the name of a member.
    dir: Option<PathBuf>,
    /// Whether it can also be a published package: Cargo did not tell, and `dir` is that of the member with its name.
    is_unsure: bool,
}

impl Dependency {
    /// The one of `members` that it is.
    fn member<'m>(&self, members: &'m [Member]) -> Option<&'m Member> {
        members.iter().find(|member| member.name == self.package && Some(&member.dir) == self.dir.as_ref())
    }

    /// Whether code of a target of the kind `kind` can name it.
    fn is_for(&self, kind: &str, is_tested: bool) -> bool {
        match self.kind.as_deref() {
            Some("build") => kind == "custom-build",
            Some("dev") => is_tested || matches!(kind, "test" | "example" | "bench"),
            _ => kind != "custom-build",
        }
    }

    /// The name that code has for it, which is that of the library but for another name in the `Cargo.toml`.
    fn name(&self) -> String {
        self.rename.as_ref().unwrap_or(&self.package).replace('-', "_")
    }

    /// The same, where it can be one of `members`: the library of that can have another name than its package.
    fn name_in(&self, members: &[Member]) -> String {
        let own = self.member(members).filter(|_| self.rename.is_none()).and_then(Member::library);
        own.map_or_else(|| self.name(), |(name, _)| name)
    }
}

impl Member {
    /// The root of its library, and the name that code has for that.
    fn library(&self) -> Option<(String, &Path)> {
        let is_library = |kinds: &[String]| kinds.iter().any(|kind| kind.contains("lib") || kind == "proc-macro");
        self.targets.iter().find(|(_, kinds, _)| is_library(kinds)).map(|(name, _, root)| (name.replace('-', "_"), root.as_path()))
    }

    /// The root of its target `name` of the kind `kind`, as [`NotIndexed`] has them.
    pub fn root_of(&self, name: &str, kind: &str) -> Option<&Path> {
        let is_it = |kinds: &[String]| kinds.iter().any(|own| own == kind || kind == "lib" && (own.contains("lib") || own == "proc-macro"));
        self.targets.iter().find(|(own, kinds, _)| own == name && is_it(kinds)).map(|(.., root)| root.as_path())
    }

    /// The crates of the workspace that the code of one of its targets can name, each with the root of the library.
    pub fn named_by(&self, members: &[Member], kind: &str, is_tested: bool) -> BTreeMap<String, PathBuf> {
        let used = self.uses.iter().filter(|used| used.is_for(kind, is_tested)).filter_map(|used| {
            let (_, root) = used.member(members)?.library()?;
            Some((used.name_in(members), root.to_path_buf()))
        });
        let own = self.library().filter(|_| !matches!(kind, "lib" | "custom-build")).map(|(name, root)| (name, root.to_path_buf()));
        used.chain(own).collect()
    }

    /// The crates that its code can name beside `names`, those that are known by their roots. Of these it has the ones that can also be a published package.
    pub fn named_outside(&self, members: &[Member], names: &BTreeMap<String, PathBuf>) -> BTreeSet<String> {
        let is_outside = |used: &&Dependency| used.is_unsure || used.member(members).is_none() && !names.contains_key(&used.name());
        self.uses.iter().filter(is_outside).map(|used| used.name_in(members)).collect()
    }
}

/// What the index does not have of a crate.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lacks {
    All,
    /// Its unit tests alone.
    Tests,
    /// What changed since it was indexed.
    Changes,
}

/// A crate of the workspace that is known by its texts, for want of an index.
#[derive(Clone)]
pub struct CrateByText {
    /// The name that code has for it.
    pub name: String,
    /// The directory of its package.
    pub package: PathBuf,
    pub root: PathBuf,
    pub lacks: Lacks,
    /// The crates that its code can name and that are known, each with the root of the library: those of the workspace, and of packages in other folders.
    pub names: BTreeMap<String, PathBuf>,
    /// Those outside the workspace, by these names. What both have can be either.
    pub outside: BTreeSet<String>,
    /// Whether it is compiled with `cfg(test)`. `None` for one that is also compiled without.
    pub in_tests: Option<bool>,
}

/// The same for a target of the kind `kind`.
pub(super) fn in_tests(kind: &str) -> Option<bool> {
    match kind {
        "test" | "bench" => Some(true),
        "custom-build" => Some(false),
        _ => None,
    }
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

pub(super) fn members(meta: &Value) -> Vec<Member> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let all = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let packages = all(&meta["packages"]);
    let dir_of = |package: &Value| Some(canonicalize_best_effort(Path::new(package["manifest_path"].as_str()?).parent()?));
    let dependency = |dependency: &Value| {
        let (package, word) = (text(&dependency["name"]), |key: &str| dependency[key].as_str().map(str::to_string));
        let is_unsure = dependency["is_unsure"] == true;
        let like_it = || packages.iter().find(|member| member["name"] == *package).filter(|_| is_unsure).and_then(dir_of);
        let dir = dependency["path"].as_str().map(|path| canonicalize_best_effort(Path::new(path))).or_else(like_it);
        Dependency { package, rename: word("rename"), kind: word("kind"), dir, is_unsure }
    };
    let member = |package: &Value| {
        let target = |target: &Value| (text(&target["name"]), all(&target["kind"]).iter().map(text).collect(), canonicalize_best_effort(Path::new(&text(&target["src_path"]))));
        Some(Member {
            name: text(&package["name"]),
            dir: dir_of(package)?,
            targets: all(&package["targets"]).iter().map(target).collect(),
            uses: all(&package["dependencies"]).iter().map(dependency).collect(),
        })
    };
    // Without the dependencies outside, these are the members.
    packages.iter().filter_map(member).collect()
}

/// The names of the packages that `package` can use, and its own.
fn used_by<'m>(members: &'m [Member], package: &'m Member) -> BTreeSet<&'m str> {
    let (mut used, mut left) = (BTreeSet::from([package.name.as_str()]), vec![package]);
    while let Some(package) = left.pop() {
        left.extend(package.uses.iter().filter_map(|dependency| dependency.member(members)).filter(|member| used.insert(&member.name)));
    }
    used
}

impl WorkspaceIndex {
    /// The targets without an index that can use an item of one of `crates`, by the names that paths have for them. `declared` answers
    /// which files the texts of a crate name, by its root.
    pub fn without_index(&self, crates: &[&str], declared: impl Fn(&Path) -> BTreeSet<PathBuf>) -> WithoutIndex<'_> {
        let has_item = |member: &&Member| member.targets.iter().any(|(name, ..)| crates.contains(&name.replace('-', "_").as_str()));
        let can_use = |members: &[Member], member: &Member| {
            let owners: BTreeSet<&str> = members.iter().filter(has_item).map(|member| member.name.as_str()).collect();
            !used_by(members, member).is_disjoint(&owners)
        };
        self.without_index_of(can_use, declared)
    }

    /// The targets without an index that compile `file`, one that the index does not have, and whether their texts say so. When no text does they are those
    /// that have it in their folder. `declared` as for [`Self::without_index`].
    pub fn not_indexed_with(&self, file: &Path, declared: impl Fn(&Path) -> BTreeSet<PathBuf>) -> (Vec<&NotIndexed>, bool) {
        let without = self.without_index_of(|_, _| true, declared);
        let of_texts = without.targets_naming(file);
        if of_texts.is_empty() {
            (without.targets_of(file, false), false)
        } else {
            (of_texts, true)
        }
    }

    /// The crates that the code of a target of `member` can name and that are known by their roots: those of the workspace, and the ones in other folders that
    /// this index has.
    pub(super) fn named_in(&self, member: &Member, members: &[Member], (kind, is_tested): (&str, bool)) -> BTreeMap<String, PathBuf> {
        let mut names = member.named_by(members, kind, is_tested);
        for used in member.uses.iter().filter(|used| used.is_for(kind, is_tested) && used.member(members).is_none()) {
            let Some(dir) = &used.dir else { continue };
            let is_it =
                |unit: &usize| self.source_root_at(*unit).is_some_and(|root| canonicalize_cached(root) == *dir) && self.target_kind_at(*unit) != Some(TargetKind::CustomBuild);
            let root = (0..self.readers.len()).find(is_it).and_then(|unit| self.crate_root(unit));
            names.extend(root.map(|root| (used.name(), canonicalize_cached(&root.resolved_path()))));
        }
        names
    }

    /// The crates that this index has no data for, each once. One that lacks its unit tests alone is among them.
    pub fn crates_by_text(&self) -> Vec<CrateByText> {
        let missing = self.not_indexed().filter(|missing| !missing.is_empty()).unwrap_or_default();
        let meta = (!missing.is_empty()).then(|| cargo_metadata_now(&find_manifest_path(self)?)).flatten();
        let members = meta.as_ref().map(members).unwrap_or_default();
        let mut found: Vec<CrateByText> = Vec::new();
        for member in &members {
            let own: Vec<&NotIndexed> = missing.iter().filter(|of| of.package == member.name).collect();
            for of in &own {
                let Some(root) = member.root_of(&of.target, &of.kind) else { continue };
                if found.iter().any(|known| known.root == root) {
                    continue;
                }
                let has = |tests: bool| own.iter().any(|other| (&other.target, &other.kind, other.tests) == (&of.target, &of.kind, tests));
                let names = self.named_in(member, &members, (&of.kind, has(true)));
                let outside = member.named_outside(&members, &names);
                found.push(CrateByText {
                    name: of.target.replace('-', "_"),
                    package: member.dir.clone(),
                    root: root.to_path_buf(),
                    lacks: if has(false) { Lacks::All } else { Lacks::Tests },
                    in_tests: in_tests(&of.kind),
                    names,
                    outside,
                });
            }
        }
        found
    }

    /// Those of the packages that `is_asked` holds for, which gets all members and one of them.
    fn without_index_of(&self, is_asked: impl Fn(&[Member], &Member) -> bool, declared: impl Fn(&Path) -> BTreeSet<PathBuf>) -> WithoutIndex<'_> {
        let missing = self.not_indexed().unwrap_or_default();
        let meta = (!missing.is_empty()).then(|| cargo_metadata_now(&find_manifest_path(self)?)).flatten();
        let members = meta.as_ref().map(members).unwrap_or_default();
        let mut targets = Vec::new();
        for member in members.iter().filter(|member| missing.iter().any(|of| of.package == member.name) && is_asked(&members, member)) {
            for of in missing.iter().filter(|of| of.package == member.name) {
                let root = member.root_of(&of.target, &of.kind).map(Path::to_path_buf);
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

    /// The ones that `file` is the root of, or a file that their texts name.
    fn targets_naming(&self, file: &Path) -> Vec<&'w NotIndexed> {
        let file = canonicalize_best_effort(file);
        self.targets.iter().filter(|target| target.root == file || target.declared.contains(&file)).map(|target| target.of).collect()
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
        let naming = |file: &str| without.targets_naming(&dir.join(file)).iter().map(|of| of.target.as_str()).collect::<Vec<_>>();
        assert_eq!(["src/lib.rs", "tests/all.rs", "shared/all.rs", "parts/mod.rs"].map(naming), [["b"], ["all"], ["all"], ["build"]]);
        assert_eq!(["src/more.rs", "tests/new.rs", "helper.rs"].map(naming), [Vec::<&str>::new(), vec![], vec![]]);
    }

    #[test]
    fn a_package_uses_what_its_dependencies_use() {
        let package = |name: &str, uses: &[&str]| {
            let dependencies: Vec<Value> = uses.iter().map(|name| serde_json::json!({ "name": name, "path": format!("/no/ws/{name}") })).collect();
            serde_json::json!({ "name": name, "manifest_path": format!("/no/ws/{name}/Cargo.toml"), "dependencies": dependencies,
                "targets": [{ "name": name, "kind": ["lib"], "src_path": format!("/no/ws/{name}/src/lib.rs") }] })
        };
        let meta = serde_json::json!({ "packages": [package("low", &["serde"]), package("mid", &["low"]), package("top", &["mid"]), package("side", &["low"])] });
        let members = members(&meta);
        let used = |name: &str| Vec::from_iter(used_by(&members, members.iter().find(|member| member.name == name).unwrap()));
        assert_eq!((used("top"), used("side"), used("low")), (vec!["low", "mid", "top"], vec!["low", "side"], vec!["low"]));
    }

    /// The name of a package does not tell which one it is.
    #[test]
    fn a_dependency_is_a_member_by_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonicalize_best_effort(dir.path());
        let package = |name: &str, dependencies: Value| {
            serde_json::json!({ "name": name, "manifest_path": root.join(name).join("Cargo.toml"), "dependencies": dependencies,
                "targets": [{ "name": name, "kind": ["lib"], "src_path": root.join(name).join("src/lib.rs") }] })
        };
        let uses = serde_json::json!([
            { "name": "low-level", "path": root.join("low-level") },
            { "name": "low-level", "path": root.join("other"), "rename": "other-one" },
            { "name": "low-level", "source": "registry+https://github.com/rust-lang/crates.io-index", "rename": "published" },
            { "name": "serde" },
        ]);
        let mut meta = serde_json::json!({ "workspace_root": root, "packages": [package("low-level", serde_json::json!([])), package("top", uses)] });
        let named = |meta: &Value| {
            let members = members(meta);
            let inside = members[1].named_by(&members, "lib", false);
            let outside = members[1].named_outside(&members, &inside);
            (inside.into_keys().collect::<Vec<_>>().join(" "), Vec::from_iter(outside).join(" "))
        };
        let of = |inside: &str, outside: &str| (inside.to_string(), outside.to_string());
        assert_eq!(named(&meta), of("low_level", "other_one published serde"));
        // Cargo did not tell which one it is.
        meta["packages"][1]["dependencies"][2]["is_unsure"] = true.into();
        assert_eq!(named(&meta), of("low_level published", "other_one published serde"));
    }
}
