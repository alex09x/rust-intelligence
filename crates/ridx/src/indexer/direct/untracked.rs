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
    known.retain(|f| sources_before.contains(&place(Path::new(f))));
    write_known(variant_out_dir, &known);
}

/// The `.rs` files under `work_dir`, each by [`place`]: through hidden directories and directory symlinks, as the
/// walk of the fast path goes (each directory once), but not into `target` or `.git` (review of PR #31).
pub(crate) fn snapshot(work_dir: &Path) -> HashSet<PathBuf> {
    let mut out = HashSet::new();
    let mut visited = HashSet::new();
    let mut stack = vec![work_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if !visited.insert(dir.canonicalize().unwrap_or_else(|_| dir.clone())) {
            continue;
        }
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            if path.is_dir() {
                if name != "target" && name != ".git" {
                    stack.push(path);
                }
            } else if path.extension().is_some_and(|x| x == "rs") {
                out.insert(place(&path));
            }
        }
    }
    out
}

/// A file by its directory, resolved, and its own name: a symlink is its own place, not its target's.
fn place(path: &Path) -> PathBuf {
    let dir = path.parent().map(|d| d.canonicalize().unwrap_or_else(|_| d.to_path_buf())).unwrap_or_default();
    path.file_name().map_or(dir.clone(), |n| dir.join(n))
}
