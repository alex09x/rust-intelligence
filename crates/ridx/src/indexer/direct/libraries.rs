/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The libraries a unit was compiled against, which its recorded arguments name. They may be gone: `target/ridx_cargo`
//! takes gigabytes and is deleted to free the disk. rustc then reports a library missing and resolves nothing the unit
//! takes from it, and a save published that index, with the references gone, as a success. Such a unit is Cargo's to
//! compile, which builds its libraries first.

use crate::indexer::extra_libraries;
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The file beside the manifest that sends the next run to Cargo, and says why. A session found libraries gone, and a
/// run compares only the sources with the index: it would find nothing to do.
const GONE: &str = "libraries_gone.txt";

/// Which library the unit `name`, compiled with `args` in `root`, needs and has not; `None` when all are there.
pub(crate) fn gone(name: &str, args: &[String], root: &Path) -> Option<String> {
    missing(args, root).map(|library| format!("'{name}' needs {}, which is not there", library.display()))
}

/// The first path of `args` that is not there: the file of an `--extern`, or a directory of `-L dependency=`, where
/// rustc finds the libraries behind those.
fn missing(args: &[String], root: &Path) -> Option<PathBuf> {
    // A crate of the sysroot has no file.
    let file = |spec: &str| spec.split_once('=').map(|(_, file)| root.join(file));
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let path = match arg {
            "--extern" => args.next().and_then(file),
            "-L" => args.next().and_then(|dir| dir.strip_prefix("dependency=")).map(|dir| root.join(dir)),
            _ => arg.strip_prefix("--extern=").and_then(file).or_else(|| arg.strip_prefix("-Ldependency=").map(|dir| root.join(dir))),
        };
        if path.as_ref().is_some_and(|path| !path.exists()) {
            return path;
        }
    }
    None
}

/// What rustc says of a library it looked for in vain, of the `messages` of a compile: the file of one behind those the
/// unit names went from a directory that stayed (`missing` does not know its name), one went since, or the one there is
/// of another build than those that use it. An `extern crate` of a crate the unit was never given is an error of the text.
pub(crate) fn not_found(messages: &[Value]) -> Option<&str> {
    let behind = |text: &str| (text.starts_with("can't find crate for ") || text.starts_with("found possibly newer version of crate ")) && text.contains("` which `");
    messages.iter().filter_map(|m| m["message"].as_str()).find(|text| behind(text) || text.starts_with("extern location for "))
}

/// Whether the unit compiled with `args` is a library (or another target), not a test harness.
pub(super) fn is_lib(args: &[String]) -> bool {
    !args.iter().any(|a| a == "--test")
}

/// Whether the unit compiled with `args` is a macro crate: its dependents need the library built, which only the builder does.
pub(super) fn is_proc_macro(args: &[String]) -> bool {
    args.windows(2).any(|pair| pair[0] == "--crate-type" && pair[1] == "proc-macro") || args.iter().any(|arg| arg == "--crate-type=proc-macro")
}

/// The crates the unit compiled with `args` uses (`--extern`): the name it has for each, and the file of the library. A crate
/// of the sysroot has no file.
pub(crate) fn externs(args: &[String]) -> Vec<(&str, Option<&Path>)> {
    let mut found = Vec::new();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let spec = if arg == "--extern" { args.next() } else { arg.strip_prefix("--extern=") };
        let Some(spec) = spec else { continue };
        let (name, file) = spec.split_once('=').map_or((spec, None), |(name, file)| (name, Some(Path::new(file))));
        // Behind its options, as in `noprelude:name`.
        found.push((name.rsplit(':').next().unwrap_or(name), file));
    }
    found
}

/// The file, without its extension, that the unit of the crate `name` compiled with `args` leaves for those that use it:
/// `lib<name>` and its `-C extra-filename`. It tells the libraries of one name apart.
pub(crate) fn file_stem(name: &str, args: &[String]) -> String {
    let mut extra = "";
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let option = if arg == "-C" { args.next().map(String::as_str) } else { arg.strip_prefix("-C") };
        extra = option.and_then(|option| option.strip_prefix("extra-filename=")).unwrap_or(extra);
    }
    format!("lib{name}{extra}")
}

/// Which library the unit `name`, compiled with `args`, has as it was before an edit. Only the builder makes it again. Of
/// `recompiled`, the files of those compiled without the builder since, the last is in `direct_deps`. Another one there is of a
/// text before. One of an earlier run of Mitts, which named it otherwise, is it when its crate is one of `recompiled`: neither
/// the index in `variant_out_dir` nor what lies beside it has a record of it.
pub(super) fn outdated(name: &str, args: &[String], recompiled: &HashSet<String>, direct_deps: &Path, variant_out_dir: &Path) -> Option<String> {
    let of_crate = |file: &str| file.split('-').next().unwrap_or(file).to_string();
    let recorded = [variant_out_dir.join(".deps"), extra_libraries::dir(variant_out_dir)];
    let as_before = |file: &&Path| {
        let Some(stem) = file.file_stem().and_then(|stem| stem.to_str()) else { return false };
        if file.parent() == Some(direct_deps) {
            return !recompiled.contains(stem);
        }
        let record = format!("{}.json", stem.strip_prefix("lib").unwrap_or(stem));
        let is_known = recompiled.contains(stem) || recorded.iter().any(|dir| dir.join(&record).is_file());
        !is_known && recompiled.iter().any(|other| of_crate(other) == of_crate(stem))
    };
    let library = externs(args).into_iter().filter_map(|(_, file)| file).find(as_before)?;
    Some(format!("'{name}' needs {}, which is older than its crate", library.display()))
}

/// Sends the next run of the index in `base_out_dir` to Cargo.
pub(crate) fn ask_for_cargo(base_out_dir: &Path, why: &str) {
    let _ = fs::write(base_out_dir.join(GONE), why);
}

/// Why the run of the index in `base_out_dir` goes to Cargo, when a session asked for that.
pub(crate) fn asked_for_cargo(base_out_dir: &Path) -> Option<String> {
    fs::read_to_string(base_out_dir.join(GONE)).ok()
}

/// Cargo's check of the index in `base_out_dir` ended, with errors or not: a crate with errors has no library to give, and
/// the edit that fixes it finds the ones its dependents need gone.
pub(crate) fn cargo_ran(base_out_dir: &Path) {
    let _ = fs::remove_file(base_out_dir.join(GONE));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_library_that_is_gone_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("out")).unwrap();
        fs::write(root.join("out/liba.rmeta"), "").unwrap();
        let absent = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            missing(&args, root).map(|p| p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
        };
        let there = root.join("out/liba.rmeta").display().to_string();
        assert_eq!(absent(&["rustc", "--extern", &format!("priv:a={there}"), "--extern=a=out/liba.rmeta", "-L", "dependency=out", "-Ldependency=out"]), None);
        assert_eq!(absent(&["rustc", "--extern", "proc_macro", "--extern=std", "-L", "native=none", "-L", "none"]), None, "names no library of Cargo's");
        assert_eq!(absent(&["rustc", "--extern", "a=out/liba.rmeta", "--extern", "noprelude:b=out/libb.rmeta"]).as_deref(), Some("out/libb.rmeta"));
        assert_eq!(absent(&["rustc", "--extern=b=out/libb.rlib"]).as_deref(), Some("out/libb.rlib"));
        // The library is there, what it was compiled against is not.
        assert_eq!(absent(&["rustc", "--extern", "a=out/liba.rmeta", "-L", "dependency=gone"]).as_deref(), Some("gone"));
        assert_eq!(absent(&["rustc", "-Ldependency=gone"]).as_deref(), Some("gone"));
    }

    #[test]
    fn test_a_library_of_another_check_is_outdated_by_a_save_of_its_crate() {
        let variant = tempfile::tempdir().unwrap();
        for file in [".deps/base-1.json", ".deps/util-1.json", ".deps/util-9.json", ".extra/.deps/base-3.json"] {
            let file = variant.path().join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "").unwrap();
        }
        let in_dir = |dir: &str, recompiled: &[&str], library: &str| {
            let recompiled = recompiled.iter().map(|file| file.to_string()).collect();
            let args = ["rustc", "--extern", "std", "--extern", &format!("other={dir}/{library}.rmeta")].map(str::to_string);
            outdated("app", &args, &recompiled, Path::new("/direct"), variant.path()).is_some()
        };
        let named = |recompiled: &[&str], library: &str| in_dir("/deps", recompiled, library);
        assert!(named(&["libbase-1"], "libbase-2"), "of another run");
        assert!(!named(&["libbase-1"], "libbase-3"), "with another feature");
        assert!(!named(&["libbase-1"], "libbase-1"), "the one compiled here");
        assert!(!named(&[], "libbase-1") && !named(&[], "libbase-2"), "none was compiled here");
        assert!(!named(&["libutil-1"], "libutil-9"), "another crate of the index with that name");
        assert!(!named(&["libbase-1"], "libbase_more-2") && !named(&["libbase_more-1"], "libbase-2"));
        assert!(!in_dir("/direct", &["libbase-1"], "libbase-1") && in_dir("/direct", &["libutil-1"], "libbase-1"), "the builder compiled it since");
    }

    #[test]
    fn test_rustc_tells_a_library_it_did_not_find() {
        let told = |text: &str| not_found(&[serde_json::json!({ "message": "mismatched types" }), serde_json::json!({ "message": text })]).is_some();
        assert!(told("can't find crate for `base` which `mid` depends on"));
        assert!(told("found possibly newer version of crate `base` which `mid` depends on"));
        assert!(told("extern location for mid does not exist: /w/out/libmid.rmeta"));
        assert!(!told("can't find crate for `typo`") && !told("cannot find function `base` in crate `mid`"));
    }
}
