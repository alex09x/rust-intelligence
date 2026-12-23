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

use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The file beside the manifest that sends the next run to Cargo, and says why. A session found libraries gone, and a
/// run compares only the sources with the index: it would find nothing to do.
const GONE: &str = "libraries_gone.txt";

/// Which library the unit `name`, compiled with `args` in `root`, needs and has not; `None` when all are there.
pub(crate) fn gone(name: &str, args: &[String], root: &Path) -> Option<String> {
    missing(args, root).map(|library| format!("'{name}' needs {}, which is gone", library.display()))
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

/// The names a library is passed under in `--extern` (crate and package name, with `-` or `_`), and its unit id.
pub(super) fn lib_names(target_id: &str, name: &str, env: &HashMap<String, String>) -> Vec<String> {
    let mut names = vec![target_id.to_string(), name.to_string(), name.replace('-', "_")];
    if let Some(pkg) = env.get("CARGO_PKG_NAME") {
        names.extend([pkg.clone(), pkg.replace('-', "_")]);
    }
    names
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
    fn test_rustc_tells_a_library_it_did_not_find() {
        let told = |text: &str| not_found(&[serde_json::json!({ "message": "mismatched types" }), serde_json::json!({ "message": text })]).is_some();
        assert!(told("can't find crate for `base` which `mid` depends on"));
        assert!(told("found possibly newer version of crate `base` which `mid` depends on"));
        assert!(told("extern location for mid does not exist: /w/out/libmid.rmeta"));
        assert!(!told("can't find crate for `typo`") && !told("cannot find function `base` in crate `mid`"));
    }
}
