/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The libraries a unit is compiled against, from a directory of one run: `--extern` names some, and rustc looks for the
//! ones behind those in `-L dependency=`. A unit compiled again needs the same files, not later builds of the crates.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::{fs, io};

/// What is taken of one directory: the files `--extern` names, and all its libraries when it is searched.
#[derive(Default)]
struct Wanted {
    named: HashSet<OsString>,
    searched: bool,
}

/// Keeps the libraries of `args` that are in a directory `goes` holds true of, in the one `kept` has for it, and has `args`
/// name them there.
pub(super) fn keep(args: &mut [String], kept: impl Fn(&Path) -> PathBuf, goes: impl Fn(&Path) -> bool) -> io::Result<()> {
    let paths = library_paths(args);
    let mut wanted: BTreeMap<PathBuf, Wanted> = BTreeMap::new();
    for &(arg, start, searched) in &paths {
        let path = Path::new(&args[arg][start..]);
        if searched {
            wanted.entry(path.to_path_buf()).or_default().searched = true;
        } else if let (Some(dir), Some(file)) = (path.parent(), path.file_name()) {
            wanted.entry(dir.to_path_buf()).or_default().named.insert(file.to_os_string());
        }
    }
    wanted.retain(|dir, _| goes(dir));
    for (dir, files) in &wanted {
        take(dir, &kept(dir), files)?;
    }
    for (arg, start, searched) in paths {
        let path = Path::new(&args[arg][start..]);
        let dir = if searched { Some(path) } else { path.parent() };
        let Some(dir) = dir.filter(|dir| wanted.contains_key(*dir)) else { continue };
        let now = if searched { kept(dir) } else { kept(dir).join(path.file_name().unwrap_or_default()) };
        args[arg] = format!("{}{}", &args[arg][..start], now.display());
    }
    Ok(())
}

/// Where `args` name libraries: the argument, the start of the path in it, and whether that is a directory searched.
pub(super) fn library_paths(args: &[String]) -> Vec<(usize, usize, bool)> {
    let mut found = Vec::new();
    for (i, arg) in args.iter().enumerate().skip(1) {
        let file = |spec: &str| spec.find('=').map(|at| (arg.len() - spec.len() + at + 1, false));
        let directory = |spec: &str| spec.strip_prefix("dependency=").map(|dir| (arg.len() - dir.len(), true));
        let path = match args[i - 1].as_str() {
            "--extern" => file(arg),
            "-L" => directory(arg),
            _ => arg.strip_prefix("--extern=").and_then(file).or_else(|| arg.strip_prefix("-L").and_then(directory)),
        };
        found.extend(path.map(|(start, searched)| (i, start, searched)));
    }
    found
}

/// Puts the files `wanted` of `from` into `to`, as far as they are not there. One of the build before is replaced: that build left it in
/// `from`, and a unit that started early took it.
fn take(from: &Path, to: &Path, wanted: &Wanted) -> io::Result<()> {
    let names = |dir: &Path| fs::read_dir(dir).map(|entries| entries.flatten().map(|entry| entry.file_name()).collect::<HashSet<_>>());
    let (all, kept) = (names(from)?, names(to).unwrap_or_default());
    let is_kept = |name: &OsString| kept.contains(name) && is_same(&from.join(name), &to.join(name));
    let missing = all.iter().filter(|name| (wanted.named.contains(*name) || (wanted.searched && is_library(name, &all))) && !is_kept(name));
    let missing: Vec<&OsString> = missing.collect();
    // For a unit that uses no crate too: `ridx index` takes a directory that is not there for libraries that are gone.
    fs::create_dir_all(to)?;
    if missing.is_empty() {
        return Ok(());
    }
    // The units of a run start side by side, and one of them takes a library for all.
    let _lock = super::lock(to)?;
    missing.into_iter().map(|name| (from.join(name), to.join(name))).filter(|(library, place)| !is_same(library, place)).try_for_each(|(library, place)| link(&library, &place))
}

/// A library rustc can load. An `.rlib` holds the code of the crate too, which a check does not need where the metadata is
/// in a file of its own.
fn is_library(name: &OsStr, all: &HashSet<OsString>) -> bool {
    let file = Path::new(name);
    match file.extension().and_then(OsStr::to_str) {
        // One being written is `.tmp_…` for as long.
        _ if name.as_encoded_bytes().starts_with(b".") => false,
        Some("rmeta" | "so" | "dylib" | "dll") => true,
        Some("rlib") => !all.contains(file.with_extension("rmeta").as_os_str()),
        _ => false,
    }
}

/// Whether `place` is the file `library` as it is now, or was made of it.
fn is_same(library: &Path, place: &Path) -> bool {
    let state = |file: &Path| fs::metadata(file).and_then(|meta| Ok((meta.len(), meta.modified()?))).ok();
    state(library).is_some_and(|library| state(place) == Some(library))
}

/// Has `place` be the file `library`, which takes no room for as long as both are there.
pub(super) fn link(library: &Path, place: &Path) -> io::Result<()> {
    // The library of a procedural macro is a link itself, into the store of the run.
    let library = library.canonicalize()?;
    if fs::hard_link(&library, place).is_ok() {
        return Ok(());
    }
    // Another file is there, or it is on another disk.
    let beside = place.with_file_name(format!(".ridx-{}-{}", std::process::id(), place.file_name().unwrap_or_default().to_string_lossy()));
    let _ = fs::remove_file(&beside);
    if fs::hard_link(&library, &beside).is_err() {
        fs::copy(&library, &beside)?;
        let modified = fs::metadata(&library)?.modified()?;
        fs::File::options().write(true).open(&beside)?.set_times(fs::FileTimes::new().set_modified(modified))?;
    }
    fs::rename(&beside, place)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_libraries_of_a_directory_that_goes_are_kept() {
        let dir = std::env::temp_dir().join(format!("ridx_keep_libraries_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (store, target, kept) = (dir.join("store/deps-1"), dir.join("target/deps"), dir.join("target/kept/1"));
        fs::create_dir_all(&store).unwrap();
        fs::create_dir_all(&target).unwrap();
        for file in ["liba.rmeta", "libb.rmeta", "libb.rlib", "libc.rlib", "libd.rlib", "libd.rmeta", ".tmp_1_a.rmeta", "a.d"] {
            fs::write(store.join(file), file).unwrap();
        }
        let given = [
            "rustc",
            "--extern",
            &format!("priv:a={}", store.join("liba.rmeta").display()),
            &format!("--extern=d={}", store.join("libd.rlib").display()),
            "--extern",
            "proc_macro",
            "-L",
            &format!("dependency={}", store.display()),
            &format!("-Ldependency={}", target.display()),
            "-L",
            &format!("native={}", store.display()),
        ]
        .map(String::from);
        let keep = |args: &mut [String]| {
            let place = |from: &Path| if from == store { kept.clone() } else { panic!("{} stays", from.display()) };
            keep(args, place, |from| from != target).unwrap();
        };
        let empty = dir.join("store/deps-2");
        fs::create_dir_all(&empty).unwrap();
        let mut args = ["rustc".to_string(), format!("-Ldependency={}", empty.display())];
        super::keep(&mut args, |_| dir.join("target/kept/2"), |_| true).unwrap();
        assert!(Path::new(args[1].strip_prefix("-Ldependency=").unwrap()).is_dir(), "of a unit that uses no crate");

        let mut args = given.clone();
        keep(&mut args);

        let mut names: Vec<String> = fs::read_dir(&kept).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, [".lock", "liba.rmeta", "libb.rmeta", "libc.rlib", "libd.rlib", "libd.rmeta"], "no code but the one `--extern` names and one with no metadata beside");
        assert_eq!(args[2], format!("priv:a={}", kept.join("liba.rmeta").display()));
        assert_eq!(args[3], format!("--extern=d={}", kept.join("libd.rlib").display()));
        assert_eq!(args[7], format!("dependency={}", kept.display()));
        for i in [0, 1, 4, 5, 6, 8, 9, 10] {
            assert_eq!(args[i], given[i], "{i}");
        }

        // A unit that starts later finds one more, and one that was compiled since; the store goes, and what was kept stays.
        fs::write(store.join("libe.rmeta"), "libe.rmeta").unwrap();
        fs::remove_file(store.join("libb.rmeta")).unwrap();
        fs::write(store.join("libb.rmeta"), "libb.rmeta as it is now").unwrap();
        keep(&mut given.clone());
        fs::remove_dir_all(dir.join("store")).unwrap();
        assert_eq!(fs::read_to_string(kept.join("libe.rmeta")).unwrap(), "libe.rmeta");
        assert_eq!(fs::read_to_string(kept.join("liba.rmeta")).unwrap(), "liba.rmeta");
        assert_eq!(fs::read_to_string(kept.join("libb.rmeta")).unwrap(), "libb.rmeta as it is now");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_a_library_that_is_a_link_is_kept_as_the_file_it_leads_to() {
        let dir = std::env::temp_dir().join(format!("ridx_keep_linked_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("deps-1")).unwrap();
        fs::write(dir.join("object"), "macro").unwrap();
        std::os::unix::fs::symlink(dir.join("object"), dir.join("deps-1/libmac.dylib")).unwrap();
        let mut args = ["rustc".to_string(), "--extern".to_string(), format!("mac={}", dir.join("deps-1/libmac.dylib").display())];
        keep(&mut args, |_| dir.join("kept"), |_| true).unwrap();
        fs::remove_file(dir.join("object")).unwrap();
        assert_eq!(fs::read_to_string(args[2].strip_prefix("mac=").unwrap()).unwrap(), "macro");
        let _ = fs::remove_dir_all(&dir);
    }
}
