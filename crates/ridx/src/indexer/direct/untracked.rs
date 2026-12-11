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
    crates: &[WorkspaceCrateEntry],
    tracked: &HashSet<String>,
    not_built_here: &[PathBuf],
    since: SystemTime,
    known_before: Option<&HashSet<String>>,
) -> (HashSet<String>, Option<PathBuf>) {
    let (mut known, mut new, mut walked) = (HashSet::new(), None, HashSet::new());
    for (_, _, _, env_vars, _, _) in crates {
        let Some(crate_dir) = env_vars.get("CARGO_MANIFEST_DIR").map(Path::new) else { continue };
        if !walked.insert(crate_dir.to_path_buf()) || not_built_here.contains(&coverage::canonical(crate_dir)) {
            continue;
        }
        let found = untracked_rs_files(crate_dir, tracked, since, known_before);
        known.extend(found.known);
        new = new.or(found.new);
    }
    (known, new)
}

/// After a check that left every target with its index: the untracked files that were there when it started
/// (`sources_before`, from [`snapshot`]), which it did not compile. Without them the first edit of such a file after
/// a Cargo index looked new, went to Cargo, and so did every edit after it (review of PR #31). A file that appeared
/// while the check ran is left out, even one moved in with an old time: it may be a new target.
pub(crate) fn record_after_cargo(variant_out_dir: &Path, base_out_dir: &Path, work_dir: &Path, sources_before: &HashSet<PathBuf>) {
    let Some((_, crates, _)) = units::read_units(&variant_out_dir.join(".deps"), work_dir) else { return };
    let mut tracked: HashSet<String> = crates.iter().flat_map(|(_, _, _, _, hashes, _)| hashes.keys().cloned()).collect();
    add_config_files(&mut tracked, work_dir);
    let not_built_here = coverage::not_built_here(&base_out_dir.join(coverage::NOT_BUILT_HERE));
    // Every untracked file, then those that were there before.
    let far = SystemTime::now() + std::time::Duration::from_secs(1 << 30);
    let (mut known, _) = walk(&crates, &tracked, &not_built_here, far, None);
    known.retain(|f| sources_before.contains(&place(workspace_root(work_dir), Path::new(f))));
    write_known(variant_out_dir, &known);
}

/// The `.rs` files under `work_dir`, each by [`place`]: through hidden directories and directory symlinks, as the
/// walk of the fast path goes, but not into `target` or `.git` (review of PR #31). A file reached through a symlink is
/// kept by the path walked, so a link made later to the same directory is a new place.
pub(crate) fn snapshot(work_dir: &Path) -> HashSet<PathBuf> {
    let root = workspace_root(work_dir);
    // A package's or the workspace's build output (`target` beside a `Cargo.toml`), not a `src/target` module.
    let output = |dir: &Path| dir.file_name().is_some_and(|n| n == "target") && dir.parent().is_some_and(|p| p.join("Cargo.toml").is_file());
    super::config::rs_files_under(root, |dir| !output(dir) && dir.file_name().is_none_or(|n| n != ".git")).iter().map(|p| place(root, p)).collect()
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
        assert!(snapshot.contains(&root.join("b/src/off.rs")), "{snapshot:?}");
        assert!(snapshot.contains(&root.join("a/src/lib.rs")));
    }
}
