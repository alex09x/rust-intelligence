/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The `.rs` files of the workspace packages that no unit compiles in this configuration, listed beside the variant's
//! sidecars: an edit of one changes no unit, where an untracked file new since the index may be a new target and goes
//! to Cargo. A module under `#[cfg(target_os = "linux")]`, edited on macOS, sent every save to Cargo (10 to 15 s).

use super::config::untracked_rs_files;
use super::{coverage, units, WorkspaceCrateEntry};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The list in a variant directory, one walked path per line.
pub(crate) const KNOWN: &str = "untracked_sources.txt";

/// The list of a variant; `None` for one indexed before lists were kept.
pub(super) fn read_known(variant_out_dir: &Path) -> Option<HashSet<String>> {
    fs::read_to_string(variant_out_dir.join(KNOWN)).ok().map(|t| t.lines().map(str::to_string).collect())
}

/// Replaces the list with `known`, whole or not at all.
pub(super) fn write_known(variant_out_dir: &Path, known: &HashSet<String>) {
    let mut lines: Vec<&String> = known.iter().collect();
    lines.sort();
    let tmp = variant_out_dir.join(format!(".{KNOWN}.tmp.{}", std::process::id()));
    if fs::write(&tmp, lines.iter().map(|f| format!("{f}\n")).collect::<String>()).is_err() || fs::rename(&tmp, variant_out_dir.join(KNOWN)).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// The configuration files the fast path checks itself (Cargo.toml, Cargo.lock, build.rs...), as untracked by no unit.
pub(super) fn add_config_files(tracked: &mut HashSet<String>, work_dir: &Path) {
    for rel_path in super::config::compute_workspace_config_hashes(work_dir).keys() {
        tracked.insert(rel_path.clone());
        let full = work_dir.join(rel_path);
        tracked.insert(full.display().to_string());
        if let Ok(canon) = full.canonicalize() {
            tracked.insert(canon.display().to_string());
        }
    }
}

/// The untracked files of the package directories of `crates` (each walked once; none of a package that cannot build
/// here): those in `known_before`, or without it those there at `since`, and the first other one.
pub(super) fn walk(
    work_dir: &Path,
    crates: &[WorkspaceCrateEntry],
    tracked: &HashSet<String>,
    not_built_here: &[PathBuf],
    since: SystemTime,
    known_before: Option<&HashSet<String>>,
) -> (HashSet<String>, Option<PathBuf>) {
    let (mut known, mut new, mut walked) = (HashSet::new(), None, HashSet::new());
    let mut crate_dirs = Vec::new();
    for (_, _, _, env_vars, _, _) in crates {
        let Some(crate_dir) = env_vars.get("CARGO_MANIFEST_DIR").map(Path::new) else { continue };
        if !walked.insert(crate_dir.to_path_buf()) || not_built_here.contains(&coverage::canonical(crate_dir)) {
            continue;
        }
        crate_dirs.push(crate_dir.to_path_buf());
        let found = untracked_rs_files(crate_dir, tracked, since, known_before);
        known.extend(found.known);
        new = new.or(found.new);
    }
    match outside_files(work_dir, crates, &crate_dirs) {
        Ok(files) => {
            let found = super::config::classify(files, None, tracked, since, known_before);
            known.extend(found.known);
            (known, new.or(found.new))
        }
        Err(dir) => {
            eprintln!("[ridx-direct] fallback to Cargo: cannot list {}", dir.display());
            (known, new.or(Some(dir)))
        }
    }
}

/// The `.rs` files beside the sources a crate compiles from outside every package directory (`#[path =
/// "../../shared/engine/mod.rs"]`), and the `mod.rs` one level down: where a module added to such a module lands. A
/// file added there was never seen as new, so an index whose parent `mod added;` came first stayed up to date
/// without it, and the file was in no crate (issue #25).
fn outside_files(work_dir: &Path, crates: &[WorkspaceCrateEntry], crate_dirs: &[PathBuf]) -> Result<Vec<PathBuf>, PathBuf> {
    // A source is recorded as written too, relative to the workspace and through `..`
    // (`crates/x/src/../../shared/engine/mod.rs`).
    let resolve = |key: &String| {
        let p = work_dir.join(key);
        if !key.contains("..") {
            return p;
        }
        let in_dir = || Some(p.parent()?.canonicalize().ok()?.join(p.file_name()?));
        p.canonicalize().ok().or_else(in_dir).unwrap_or_else(|| p.clone())
    };
    // Every package directory, walked here or not: what lies in one is that package's.
    let packages: Vec<PathBuf> = crates
        .iter()
        .filter_map(|(_, _, _, env, _, _)| env.get("CARGO_MANIFEST_DIR").map(PathBuf::from))
        .flat_map(|d| [d.canonicalize().unwrap_or_else(|_| d.clone()), d])
        .collect();
    let walked = |env: &std::collections::HashMap<String, String>| env.get("CARGO_MANIFEST_DIR").is_some_and(|d| crate_dirs.iter().any(|c| c.as_path() == Path::new(d)));
    let sources: HashSet<PathBuf> = crates.iter().flat_map(|(_, _, _, _, hashes, _)| hashes.keys()).map(resolve).collect();
    let dirs: std::collections::BTreeSet<PathBuf> = crates
        .iter()
        .filter(|(_, _, _, env, _, _)| walked(env))
        .flat_map(|(_, _, _, _, hashes, _)| hashes.keys())
        .map(resolve)
        .filter(|p| !packages.iter().any(|d| p.starts_with(d)))
        .filter(|p| !p.ancestors().any(tool_or_output))
        .filter_map(|p| p.parent().map(Path::to_path_buf))
        .collect();
    let mut files = Vec::new();
    for dir in dirs {
        // A directory that cannot be listed may hold a new file: not up to date (review of PR #33).
        for entry in fs::read_dir(&dir).map_err(|_| dir.clone())? {
            let p = entry.map_err(|_| dir.clone())?.path();
            let p = if p.is_dir() { p.join("mod.rs") } else { p };
            // A source recorded only as written (`..`) is still a source.
            if p.extension().is_some_and(|x| x == "rs") && !sources.contains(&p) && !sources.contains(&p.canonicalize().unwrap_or_else(|_| p.clone())) {
                files.push(p);
            }
        }
    }
    Ok(files)
}

/// Build output (`target` beside a `Cargo.toml`) or a tool's directory (`.cargo`, `.rustup`), not a `target` module.
fn tool_or_output(dir: &Path) -> bool {
    match dir.file_name().and_then(|n| n.to_str()) {
        Some(".cargo" | ".rustup") => true,
        Some("target") => dir.parent().is_some_and(|p| p.join("Cargo.toml").is_file()),
        _ => false,
    }
}

/// The source files there before a check starts, from [`snapshot`].
pub(crate) struct Snapshot {
    /// The `.rs` files under the workspace root, each by [`place`].
    places: HashSet<PathBuf>,
    /// When it was taken.
    at: SystemTime,
}

/// After a check that left every target with its index: the untracked files that were there when it started
/// (`before`), which it did not compile. Without them the first edit of such a file after a Cargo index looked new,
/// went to Cargo, and so did every edit after it (review of PR #31). A file that appeared while the check ran is left
/// out, even one moved in with an old time: it may be a new target. Beside a module outside the workspace root, which
/// the snapshot does not walk, a file is known when it was last modified before the check (review of PR #33).
pub(crate) fn record_after_cargo(variant_out_dir: &Path, base_out_dir: &Path, work_dir: &Path, before: &Snapshot) {
    let Some((_, crates, _)) = units::read_units(&variant_out_dir.join(".deps"), work_dir) else { return };
    let mut tracked: HashSet<String> = crates.iter().flat_map(|(_, _, _, _, hashes, _)| hashes.keys().cloned()).collect();
    add_config_files(&mut tracked, work_dir);
    let not_built_here = coverage::not_built_here(&base_out_dir.join(coverage::NOT_BUILT_HERE));
    // Every untracked file, then those that were there before.
    let far = SystemTime::now() + std::time::Duration::from_secs(1 << 30);
    let (mut known, _) = walk(work_dir, &crates, &tracked, &not_built_here, far, None);
    let root = workspace_root(work_dir);
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    known.retain(|f| {
        let at = place(root, Path::new(f));
        if at.starts_with(&canonical_root) {
            before.places.contains(&at)
        } else {
            fs::symlink_metadata(f).and_then(|m| m.modified()).is_ok_and(|t| t < before.at)
        }
    });
    write_known(variant_out_dir, &known);
}

/// The `.rs` files under `work_dir`, each by [`place`]: through hidden directories and directory symlinks, as the
/// walk of the fast path goes, but not into `target` or `.git` (review of PR #31). A file reached through a symlink is
/// kept by the path walked, so a link made later to the same directory is a new place.
pub(crate) fn snapshot(work_dir: &Path) -> Snapshot {
    let at = SystemTime::now();
    let root = workspace_root(work_dir);
    // A package's or the workspace's build output (`target` beside a `Cargo.toml`), not a `src/target` module.
    let output = |dir: &Path| dir.file_name().is_some_and(|n| n == "target") && dir.parent().is_some_and(|p| p.join("Cargo.toml").is_file());
    let places = super::config::rs_files_under(root, |dir| !output(dir) && dir.file_name().is_none_or(|n| n != ".git")).iter().map(|p| place(root, p)).collect();
    Snapshot { places, at }
}

/// The root of the Cargo workspace `work_dir` is in: a check started in one member indexes its sibling members too
/// (review of PR #31).
fn workspace_root(work_dir: &Path) -> &Path {
    // The table header, with a comment after it or spaces inside (`[ workspace ] # members`).
    let header = |l: &str| l.split('#').next().is_some_and(|h| h.chars().filter(|c| !c.is_whitespace()).eq("[workspace]".chars()));
    let is_root = |d: &Path| fs::read_to_string(d.join("Cargo.toml")).is_ok_and(|t| t.lines().any(header));
    work_dir.ancestors().find(|d| is_root(d)).unwrap_or(work_dir)
}

/// A path by the one walked, with the workspace's own directory resolved (`/var` and `/private/var` on macOS are one).
fn place(work_dir: &Path, path: &Path) -> PathBuf {
    let root = work_dir.canonicalize().unwrap_or_else(|_| work_dir.to_path_buf());
    match path.strip_prefix(work_dir).or_else(|_| path.strip_prefix(&root)) {
        Ok(rest) => root.join(rest),
        Err(_) => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A check started in one member of a workspace indexes its siblings too: their files are in the snapshot.
    #[test]
    fn test_the_snapshot_of_a_member_covers_the_whole_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace] # two members\nmembers = [\"a\", \"b\"]\n").unwrap();
        for (member, file) in [("a", "src/lib.rs"), ("b", "src/off.rs")] {
            fs::create_dir_all(root.join(member).join("src")).unwrap();
            fs::write(root.join(member).join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
            fs::write(root.join(member).join(file), "").unwrap();
        }
        let snapshot = snapshot(&root.join("a"));
        assert!(snapshot.places.contains(&root.join("b/src/off.rs")), "{:?}", snapshot.places);
        assert!(snapshot.places.contains(&root.join("a/src/lib.rs")));
    }

    /// Issue #25: `app` includes `shared/engine/mod.rs` with `#[path]` from outside its package. A file added beside it
    /// was not seen as new: with the parent's `mod added;` reindexed first, the index stayed without the file, which
    /// was in no crate for good.
    #[test]
    fn test_a_file_added_beside_a_module_outside_the_package_is_new() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (app, engine) = (root.join("app"), root.join("shared/engine"));
        fs::create_dir_all(app.join("src")).unwrap();
        fs::create_dir_all(engine.join("deeper")).unwrap();
        for (file, text) in
            [(app.join("src/lib.rs"), "#[path = \"../../shared/engine/mod.rs\"] pub mod engine;\n"), (engine.join("mod.rs"), "pub mod left;\n"), (engine.join("left.rs"), "")]
        {
            fs::write(file, text).unwrap();
        }
        // Sources as a sidecar records them: absolute, and as written through `..` relative to the workspace.
        let hashes: std::collections::HashMap<String, u64> =
            [app.join("src/lib.rs").display().to_string(), "app/src/../../shared/engine/mod.rs".into(), "app/src/../../shared/engine/left.rs".into()]
                .into_iter()
                .map(|k| (k, 1))
                .collect();
        let env = [("CARGO_MANIFEST_DIR".to_string(), app.display().to_string())].into_iter().collect();
        let crates = vec![("app".to_string(), "lib".to_string(), Vec::new(), env, hashes.clone(), PathBuf::new())];
        let tracked: HashSet<String> = hashes.keys().cloned().collect();
        let since = SystemTime::now() + std::time::Duration::from_secs(60);

        let (known, new) = walk(&root, &crates, &tracked, &[], since, None);
        assert_eq!((known.len(), new), (0, None), "the module's own files, recorded only through `..`, are its sources");
        fs::write(engine.join("added.rs"), "").unwrap();
        fs::write(engine.join("deeper/mod.rs"), "").unwrap();
        let list: HashSet<String> = HashSet::new();
        let (_, new) = walk(&root, &crates, &tracked, &[], since, Some(&list));
        assert!(new.is_some_and(|p| p == engine.join("added.rs") || p == engine.join("deeper/mod.rs")), "a new file beside it is new");
        let list: HashSet<String> = [engine.join("added.rs"), engine.join("deeper/mod.rs")].iter().map(|p| p.display().to_string()).collect();
        assert_eq!(walk(&root, &crates, &tracked, &[], since, Some(&list)).1, None, "one a check listed is known");

        // Review of PR #33: a directory named `target` that is no build output is walked like any other.
        assert!(!tool_or_output(&root.join("shared")) && !tool_or_output(&root.join("shared/target")));
        fs::write(root.join("Cargo.toml"), "").unwrap();
        assert!(tool_or_output(&root.join("target")) && tool_or_output(&root.join("x/.cargo")));
    }
}
