/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What ridx wrote and nothing used for long goes, once a day after a run. A workspace has an index, and a directory the
//! builder compiled it in, for each `Cargo.lock`, set of features and compiler it had: they are taken as they are when it
//! is so again, and stayed for good. So did the files of the shared cache, one for each dependency as it was compiled.
//! `RIDX_CLEAN=0` keeps all of it.
//!
//! An index and a build directory have the time of their last use in the file [`USED`]. A file of the shared cache has it as
//! the time it was last read: a run sets it, and so does opening the index: not every system keeps that time.

use super::replace_file::write_replacing;
use super::shared_cache::{file_of, library_dir};
use super::types::PublishedVariant;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DAY: u64 = 24 * 60 * 60;
/// How many days an index or a build directory stays unused.
const IN_WORKSPACE: u64 = 7;
/// How many days a file of the shared cache does. A workspace not opened for longer compiles what it misses again.
const IN_CACHE: u64 = 30;
pub(super) const USED: &str = "last_used";
/// Has the time a directory was last looked through as its own, and the first time in it.
const LOOKED_THROUGH: &str = "last_cleaned";
/// Where unused indexes and build directories are put, to be deleted while the next run goes.
const ASIDE: &str = "unused";

/// How many whole days ago `time` was: none for one still to come.
fn days_since(time: SystemTime) -> u64 {
    SystemTime::now().duration_since(time).map_or(0, |since| since.as_secs() / DAY)
}

fn written(file: &Path) -> Option<SystemTime> {
    fs::metadata(file).and_then(|m| m.modified()).ok()
}

/// Notes that `dir`, an index or a build directory, is used now.
pub(super) fn note_use_of(dir: &Path) {
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(USED));
    let _ = file.and_then(|file| file.set_modified(SystemTime::now()));
}

/// Notes that `variant`, the index published in `base_out_dir`, is used, and what it takes from the shared cache. Once a
/// day is enough, unless it was published since.
pub(super) fn note_use(base_out_dir: &Path, variant: &Path, cache_dir: &Path) {
    let published = base_out_dir.join("ridx_manifest.json");
    let noted = written(&variant.join(USED)).filter(|noted| days_since(*noted) == 0);
    if noted.is_some() && noted >= written(&published) {
        return;
    }
    if let Some(manifest) = fs::read(published).ok().and_then(|b| serde_json::from_slice::<ridx_format::VariantManifest>(&b).ok()) {
        let library = manifest.sysroot_cas_key.iter().flat_map(|key| files(&library_dir(key, cache_dir)));
        let dependencies = manifest.dependency_shards.iter().filter_map(|d| file_of(&d.object_path, &d.unit_key, cache_dir));
        dependencies.chain(library).for_each(|file| ridx_format::note_cache_use(&file));
    }
    note_use_of(variant);
}

/// How much [`clean`] deleted.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Deleted {
    pub(crate) indexes: usize,
    pub(crate) builds: usize,
    pub(crate) cached: usize,
    pub(crate) bytes: u64,
}

impl Deleted {
    /// What to say of it, if there was anything.
    pub(crate) fn told(&self) -> Option<String> {
        let of = |count: usize, one: &str, many: &str, days: u64| (count > 0).then(|| format!("{count} {} not used for {days} days", if count == 1 { one } else { many }));
        let parts = [
            of(self.indexes, "index", "indexes", IN_WORKSPACE),
            of(self.builds, "build directory", "build directories", IN_WORKSPACE),
            of(self.cached, "file of the shared cache", "files of the shared cache", IN_CACHE),
        ];
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        (!parts.is_empty()).then(|| format!("deleted {} ({:.1} MB)", parts.join(", "), self.bytes as f64 / 1e6))
    }
}

/// Deletes what nothing used for long in the workspace whose index is in `base_out_dir`, and in the shared cache, unless
/// that was done today. It takes a while: the run has ended by then, and its index is in use.
pub(crate) fn clean(base_out_dir: &Path, cache_dir: &Path) -> Deleted {
    let mut deleted = Deleted::default();
    if std::env::var("RIDX_CLEAN").is_ok_and(|v| v == "0") {
        return deleted;
    }
    // Beside an index that is where it is by default. One elsewhere may be in the directory of another workspace.
    let builds = base_out_dir.ends_with("target/ridx").then(|| base_out_dir.with_file_name("ridx_cargo"));
    if put_aside(base_out_dir, builds.as_deref(), &mut deleted).is_some() {
        deleted.bytes = builds.iter().map(PathBuf::as_path).chain([base_out_dir]).map(|dir| delete(&dir.join(ASIDE))).sum();
    }
    if let Some(first) = begin_day(cache_dir) {
        clean_cache(cache_dir, first, &mut deleted);
        for older in older_caches(cache_dir) {
            clean_below(&older, first, &mut deleted);
        }
    }
    deleted
}

/// Cleans after the run of a command that `published` an index, and says so.
pub(crate) fn clean_after(published: &PublishedVariant) {
    if let Some(told) = clean(&published.base_out_dir, &ridx_format::resolve_cache_dir()).told() {
        eprintln!("{told}");
    }
}

fn is_done_today(dir: &Path) -> bool {
    written(&dir.join(LOOKED_THROUGH)).is_some_and(|done| days_since(done) == 0)
}

/// The first time `dir` was looked through, which may be now, when it was not yet today: that counts as done.
fn begin_day(dir: &Path) -> Option<SystemTime> {
    if is_done_today(dir) {
        return None;
    }
    let file = dir.join(LOOKED_THROUGH);
    let first = fs::read_to_string(&file).ok().and_then(|text| Some(UNIX_EPOCH + Duration::from_secs(text.trim().parse().ok()?)));
    let first = first.unwrap_or_else(SystemTime::now);
    let text = first.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs()).to_string();
    write_replacing(&file, text.as_bytes()).ok().map(|()| first)
}

/// Puts the unused indexes in `base_out_dir` and the unused directories in `builds` aside, and counts them. One an older
/// version left has no use noted, and is used now for the last time.
fn put_aside(base_out_dir: &Path, builds: Option<&Path>, deleted: &mut Deleted) -> Option<()> {
    if is_done_today(base_out_dir) {
        return None;
    }
    // A run that goes now may take any of them, and it is done after a later one.
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(base_out_dir.join(".index.lock"));
    let _lock = lock.ok().filter(|file| file.try_lock().is_ok())?;
    begin_day(base_out_dir)?;
    let active = base_out_dir.join(super::direct::published_variant(base_out_dir)?.0);
    let is_unused = |dir: &PathBuf| match written(&dir.join(USED)) {
        Some(noted) => days_since(noted) >= IN_WORKSPACE,
        None => {
            note_use_of(dir);
            false
        }
    };
    let move_all = |from: &Path, to: PathBuf| {
        let unused = directories(from).filter(|dir| is_ours(dir) && *dir != active && is_unused(dir));
        unused.filter(|dir| fs::create_dir_all(&to).is_ok() && fs::rename(dir, to.join(dir.file_name().unwrap_or_default())).is_ok()).count()
    };
    deleted.indexes = move_all(&base_out_dir.join("variants"), base_out_dir.join(ASIDE));
    deleted.builds = builds.map_or(0, |builds| move_all(builds, builds.join(ASIDE)));
    Some(())
}

/// Whether `dir` has a name an index or a build directory has: `dev-0123456789abcdef`.
fn is_ours(dir: &Path) -> bool {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let name = name.strip_prefix(ridx_format::NO_BUILD_DIR_PREFIX).unwrap_or(&name);
    ["dev-", "release-"].iter().any(|profile| name.strip_prefix(profile).is_some_and(is_hash))
}

fn is_hash(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The caches of the formats before the one of `cache_dir`, beside it: `ridx/v4` of `ridx/v5`.
fn older_caches(cache_dir: &Path) -> Vec<PathBuf> {
    let format = |dir: &Path| dir.file_name()?.to_str()?.strip_prefix('v')?.parse::<u32>().ok();
    let Some((parent, current)) = cache_dir.parent().filter(|parent| parent.ends_with("ridx")).zip(format(cache_dir)) else { return Vec::new() };
    directories(parent).filter(|dir| format(dir).is_some_and(|format| format < current)).collect()
}

/// Whether `file` was neither written nor read for long. `first` is when that was first asked of the cache: which files the
/// workspaces of an older version took until then is not known.
fn is_unused(file: &Path, first: SystemTime) -> bool {
    let Ok(of_file) = fs::symlink_metadata(file) else { return false };
    let used = [of_file.modified().ok(), of_file.accessed().ok(), Some(first)].into_iter().flatten().max();
    of_file.is_file() && used.is_some_and(|used| days_since(used) >= IN_CACHE)
}

/// Deletes the unused files of the shared cache in `dir`: `objects/ab/ab…` of the dependencies, with what their build scripts wrote in `ab….out/`, and
/// `sysroot/<key>/` with the index of a standard library, which is one in several files.
fn clean_cache(dir: &Path, first: SystemTime, deleted: &mut Deleted) {
    let name = |path: &Path| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    for of_prefix in directories(&dir.join("objects")).filter(|dir| name(dir).len() == 2) {
        let of_dependency = |file: &PathBuf| name(file).starts_with(&name(&of_prefix)) && (name(file).ends_with(".ridx") || name(file).contains(".tmp."));
        files(&of_prefix).filter(|file| of_dependency(file) && is_unused(file, first)).for_each(|file| deleted.delete_cached(&file));
        // The index of one can be about to be written: it has no file yet, or one that was just copied.
        let are_unused = |files: Vec<PathBuf>| !files.is_empty() && files.iter().all(|file| is_unused(file, first));
        let is_left = |dir: &PathBuf| name(dir).strip_suffix(".out").is_some_and(is_hash) && !dir.with_extension("ridx").exists() && are_unused(files_below(dir));
        directories(&of_prefix).filter(is_left).for_each(|dir| clean_below(&dir, first, deleted));
    }
    for library in directories(&dir.join("sysroot")).filter(|dir| is_hash(&name(dir))) {
        let parts: Vec<PathBuf> = files(&library).collect();
        // One that has none yet is being made.
        if !parts.is_empty() && parts.iter().all(|part| is_unused(part, first)) {
            clean_below(&library, first, deleted);
        }
    }
}

fn files_below(dir: &Path) -> Vec<PathBuf> {
    files(dir).flat_map(|path| if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) { files_below(&path) } else { vec![path] }).collect()
}

/// Deletes the unused files in `dir` and below, and each directory left empty.
fn clean_below(dir: &Path, first: SystemTime, deleted: &mut Deleted) {
    for path in files(dir) {
        if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            clean_below(&path, first, deleted);
        } else if is_unused(&path, first) {
            deleted.delete_cached(&path);
        }
    }
    let _ = fs::remove_dir(dir);
}

impl Deleted {
    fn delete_cached(&mut self, file: &Path) {
        let size = fs::metadata(file).map_or(0, |m| m.len());
        if fs::remove_file(file).is_ok() {
            self.cached += 1;
            self.bytes += size;
        }
    }
}

/// Deletes the directory `dir`, and tells how much was in it.
fn delete(dir: &Path) -> u64 {
    fn size(dir: &Path) -> u64 {
        files(dir).filter_map(|path| Some((fs::symlink_metadata(&path).ok()?, path))).map(|(m, path)| if m.is_dir() { size(&path) } else { m.len() }).sum()
    }
    let size = size(dir);
    fs::remove_dir_all(dir).map_or(0, |()| size)
}

fn files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path())
}

/// The directories in `dir`, without the links to one.
fn directories(dir: &Path) -> impl Iterator<Item = PathBuf> {
    files(dir).filter(|path| fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()))
}

#[cfg(test)]
#[path = "unused_tests.rs"]
mod tests;
