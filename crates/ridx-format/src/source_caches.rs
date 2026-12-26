/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where Cargo and Mitts unpack the packages a project depends on. Nobody edits the sources there, no build changes them,
//! and a package there is no workspace of its own.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// These directories in anyone's home, where they are unless a variable names another place.
const USUAL: [&str; 4] = ["/.cargo/registry/", "/.cargo/git/", "/.cache/mitts/sources/", "/.cache/mitts/git/"];

/// Whether `path` is in a directory of unpacked packages, or among the copies of what their build scripts wrote.
pub fn in_source_cache(path: &Path) -> bool {
    // One separator: a Windows path can mix them (`<temp>\.cargo/registry\...`).
    let text = path.to_string_lossy().replace('\\', "/");
    USUAL.iter().any(|dir| text.contains(dir)) || is_generated_copy(&text) || source_caches().iter().any(|dir| path.starts_with(dir))
}

/// Whether `path` is in a [`cache_generated_dir`](crate::cache_generated_dir).
fn is_generated_copy(path: &str) -> bool {
    let is_key = |name: &str| name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit());
    path.match_indices("/objects/").any(|(at, objects)| {
        let mut below = path[at + objects.len()..].split('/');
        below.next().is_some_and(|prefix| prefix.len() == 2) && below.next().and_then(|dir| dir.strip_suffix(".out")).is_some_and(is_key)
    })
}

/// The directories on this machine, as the environment names them and with their links resolved.
pub fn source_caches() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let mut dirs = source_caches_with(|name| std::env::var_os(name));
        let resolved: Vec<PathBuf> = dirs.iter().map(|dir| crate::canonicalize_best_effort(dir)).filter(|dir| !dirs.contains(dir)).collect();
        dirs.extend(resolved);
        dirs
    })
}

/// Cargo's and those of Mitts, found in the variables `var` has as each finds its own. An empty variable is not set.
fn source_caches_with(var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let set = |name: &str| var(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let home = set("HOME").or_else(|| set("USERPROFILE"));
    let in_home = |dir: &str| home.as_ref().map(|home| home.join(dir));
    let cargo = set("CARGO_HOME").or_else(|| in_home(".cargo"));
    let mitts = set("MITTS_CACHE_DIR").or_else(|| set("XDG_CACHE_HOME").map(|dir| dir.join("mitts"))).or_else(|| in_home(".cache/mitts"));
    let cargo = cargo.iter().flat_map(|dir| [dir.join("registry"), dir.join("git")]);
    cargo.chain(mitts.iter().flat_map(|dir| [dir.join("sources"), dir.join("git")])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(vars: &[(&str, &str)]) -> Vec<String> {
        let found = source_caches_with(|name| vars.iter().find(|(other, _)| *other == name).map(|(_, value)| value.into()));
        found.iter().map(|dir| dir.to_string_lossy().replace('\\', "/")).collect()
    }

    #[test]
    fn test_the_caches_are_where_cargo_and_mitts_look_for_them() {
        let usual = ["/home/me/.cargo/registry", "/home/me/.cargo/git", "/home/me/.cache/mitts/sources", "/home/me/.cache/mitts/git"];
        assert_eq!(dirs(&[("HOME", "/home/me")]), usual);
        assert_eq!(dirs(&[("USERPROFILE", "/home/me"), ("HOME", ""), ("CARGO_HOME", ""), ("MITTS_CACHE_DIR", "")]), usual);
        assert_eq!(dirs(&[("HOME", "/home/me"), ("CARGO_HOME", "/cargo")])[..2], ["/cargo/registry", "/cargo/git"]);
        assert_eq!(dirs(&[("HOME", "/home/me"), ("XDG_CACHE_HOME", "/cache")])[2..], ["/cache/mitts/sources", "/cache/mitts/git"]);
        assert_eq!(dirs(&[("XDG_CACHE_HOME", "/cache"), ("MITTS_CACHE_DIR", "/mitts")]), ["/mitts/sources", "/mitts/git"]);
        assert!(dirs(&[]).is_empty());
    }

    #[test]
    fn test_a_package_is_known_by_where_it_was_unpacked() {
        for cached in [
            "/home/user/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/foo-0.1.0",
            "/home/user/.cargo/git/checkouts/bar-12345/abc",
            "/home/user/.cache/mitts/sources/foo-0.1.0/build.rs",
            "/home/user/.cache/mitts/git/checkouts/bar-12345/abc/src/lib.rs",
            r"C:\Users\user\.cargo\registry/src\foo-0.1.0",
            "/home/user/.cache/ridx/v5/objects/ab/ab00000000000001.out/made.rs",
            r"D:\objects\ridx\objects\ab\ab00000000000001.out\sub/made.rs",
        ] {
            assert!(in_source_cache(Path::new(cached)), "{cached}");
        }
        for own in ["/home/user/project/my_crate", "/home/user/mitts/sources/foo/src/lib.rs", "/home/user/.cache/mitts-notes/src/lib.rs", "/home/user/objects/ab/made.out/lib.rs"] {
            assert!(!in_source_cache(Path::new(own)), "{own}");
        }
        for dir in source_caches() {
            assert!(in_source_cache(&dir.join("foo-0.1.0/src/lib.rs")), "{}", dir.display());
        }
    }
}
