/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The files that the build script of a dependency wrote and its code includes. They are in the build directory of one workspace, and the index of the
//! dependency is for all of them. So the index names copies, which are beside it in the shared cache: a second worktree had the index with the paths of
//! the first one, and they led nowhere when that was deleted.

use rustc_middle::ty::TyCtxt;
use rustc_span::{def_id::LOCAL_CRATE, FileName, SourceFile};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{fs, io};

thread_local! {
    /// The directories that such files are in, as the compiler names them, each with the one of the copies.
    static COPIES: RefCell<Vec<(String, PathBuf)>> = const { RefCell::new(Vec::new()) };
}

/// Sets the directories whose files the index of the crate names by their copies.
pub(crate) fn name_copies(of: Vec<(String, PathBuf)>) {
    COPIES.with_borrow_mut(|copies| *copies = of);
}

/// The name that the index has for `file`, which the compiler calls `name`.
pub(crate) fn stored_name(file: &SourceFile, name: String) -> String {
    let copy = COPIES.with_borrow(|copies| {
        let copy_of = |name: &str| copies.iter().find_map(|(dir, copy)| Some(copy.join(inside(name, dir)?)));
        // Where it is, whatever `--remap-path-prefix` calls it.
        copies.first().and_then(|_| copy_of(&path_of(file)?.to_string_lossy()).or_else(|| copy_of(&name)))
    });
    copy.map_or(name, |copy| copy.to_string_lossy().into_owned())
}

/// The path of `file` on this machine.
fn path_of(file: &SourceFile) -> Option<&Path> {
    match &file.name {
        FileName::Real(name) => name.local_path(),
        _ => None,
    }
}

/// The path of the file `name` in the directory `dir`.
fn inside<'n>(name: &'n str, dir: &str) -> Option<&'n str> {
    name.strip_prefix(dir)?.strip_prefix(['/', '\\']).filter(|path| !path.is_empty())
}

/// The files of the crate that is compiled which are in `out_dir`, by their paths there, with a hash of each.
pub(crate) fn read_from(tcx: TyCtxt<'_>, out_dir: &Path) -> BTreeMap<String, u64> {
    let files = tcx.sess.source_map().files();
    let read = files
        .iter()
        .filter(|file| file.cnum == LOCAL_CRATE)
        .filter_map(|file| path_of(file))
        .filter_map(|path| Some((path.strip_prefix(out_dir).ok()?.to_string_lossy().replace('\\', "/"), crate::hash_file_contents(path)?)));
    read.collect()
}

/// What a dependency was compiled from that its build script decides: the files in `out_dir` and the variables that the code reads, each with a hash.
/// `read` has the files that the compiler read. A macro can read another one and not say so, so the others count as well, without the directories of
/// this build in their text: a second worktree has the same ones with its own.
pub(crate) fn decided_by_script(tcx: TyCtxt<'_>, out_dir: Option<&Path>, read: &BTreeMap<String, u64>) -> BTreeMap<String, u64> {
    let target_dir = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
    let dirs = [out_dir, target_dir.as_deref()].into_iter().flatten().filter(|dir| dir.is_absolute()).map(|dir| dir.to_string_lossy().into_owned());
    let dirs: Vec<String> = dirs.flat_map(|dir| [dir.replace('\\', "\\\\"), dir.replace('\\', "/"), dir]).collect();
    let hash = |text: &str| ridx_format::fnv1a_64(dirs.iter().fold(text.to_string(), |text, dir| text.replace(dir.as_str(), "<build>")).as_bytes());

    // What the compiler read is in the code, with any path in it.
    let mut decided = read.clone();
    for (variable, value) in tcx.sess.env_depinfo.borrow().iter() {
        decided.insert(format!("env {variable}"), value.map_or(0, |value| hash(value.as_str())));
    }
    for path in out_dir.map(files_below).unwrap_or_default() {
        let Some(name) = out_dir.and_then(|dir| path.strip_prefix(dir).ok()).map(|name| name.to_string_lossy().replace('\\', "/")) else { continue };
        if let Some(bytes) = fs::read(&path).ok().filter(|_| !read.contains_key(&name)) {
            decided.insert(name, std::str::from_utf8(&bytes).map_or_else(|_| ridx_format::fnv1a_64(&bytes), hash));
        }
    }
    decided
}

/// The files in `dir` and below, without those that a linker takes: a compiler for C writes paths and times into them, and no macro reads them.
fn files_below(dir: &Path) -> Vec<PathBuf> {
    const LINKED: [&str; 14] = ["a", "d", "dll", "dylib", "exe", "exp", "ilk", "lib", "o", "obj", "pdb", "rlib", "rmeta", "so"];
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => found.extend(files_below(&path)),
            Ok(_) if path.is_file() && !path.extension().is_some_and(|extension| LINKED.iter().any(|other| extension.eq_ignore_ascii_case(other))) => found.push(path),
            _ => {}
        }
    }
    found
}

/// Copies `files` of the directory `from` to `to`, those that are not there.
pub(crate) fn copy<'f>(from: &Path, to: &Path, files: impl Iterator<Item = &'f String>) -> io::Result<()> {
    for file in files {
        let copy = to.join(file);
        if copy.is_file() {
            // One that a stopped run left can be old enough to be deleted before the index is there.
            ridx_format::note_cache_use(&copy);
            continue;
        }
        if let Some(dir) = copy.parent() {
            fs::create_dir_all(dir)?;
        }
        // Another run can make the same one.
        let written = copy.with_extension(format!("tmp.{}", std::process::id()));
        fs::copy(from.join(file), &written).and_then(|_| fs::rename(&written, &copy)).inspect_err(|_| drop(fs::remove_file(&written)))?;
    }
    Ok(())
}
