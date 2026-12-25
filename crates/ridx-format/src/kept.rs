/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a run of `ridx index` tells its driver when it builds with Mitts. Mitts compiles in directories of its own, which
//! it deletes, and leaves no file that says which variables a build script set. The driver keeps the files the index
//! needs, and finds the variables by comparing its environment with the one Mitts was started in.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};

/// The directory the driver keeps the files in. Set for a run of Mitts only.
pub const KEEP_DIR_ENV: &str = "RIDX_KEEP_DIR";
/// The name of the run: its units share what one of them kept.
pub const KEEP_RUN_ENV: &str = "RIDX_KEEP_RUN";
/// Which of the builds of the run it is: each has libraries of its own, some under the names of another one.
pub const KEEP_BUILD_ENV: &str = "RIDX_KEEP_BUILD";
/// The variables the builder was started with, as [`describe_env`] has them.
pub const GIVEN_ENV: &str = "RIDX_GIVEN_ENV";

/// The start of the name of the directory the files are kept in, beside those of Cargo's builds.
pub const KEEP_DIR_NAME: &str = "ridx-kept";

/// `vars` in one line: a hash of each with its value, and no name or value of the user's.
pub fn describe_env(vars: impl IntoIterator<Item = (OsString, OsString)>) -> String {
    let mut hashes: Vec<String> = vars.into_iter().map(|(name, value)| hash(&name, &value)).collect();
    hashes.sort();
    hashes.join(",")
}

/// The names of the `vars` the environment `described` had not, or had with another value.
pub fn added_env(described: &str, vars: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<String> {
    let given: HashSet<&str> = described.split(',').collect();
    vars.into_iter().filter(|(name, value)| !given.contains(hash(name, value).as_str())).filter_map(|(name, _)| name.into_string().ok()).collect()
}

fn hash(name: &OsStr, value: &OsStr) -> String {
    let mut bytes = env_name(name).as_encoded_bytes().to_vec();
    bytes.push(0);
    bytes.extend_from_slice(value.as_encoded_bytes());
    format!("{:016x}", crate::fnv1a_64(&bytes))
}

/// The one spelling of a variable's name: Windows takes `Path` for `PATH`.
pub fn env_name(name: &OsStr) -> Cow<'_, OsStr> {
    if cfg!(windows) {
        Cow::Owned(name.to_ascii_uppercase())
    } else {
        Cow::Borrowed(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(vars: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        vars.iter().map(|(name, value)| (name.into(), value.into())).collect()
    }

    #[test]
    fn test_the_variables_a_builder_added_are_told_from_the_ones_it_was_given() {
        let given = describe_env(vars(&[("PATH", "/bin"), ("TOKEN", "secret"), ("EMPTY", ""), ("MODE", "fast")]));
        assert!(!given.contains("TOKEN") && !given.contains("secret"), "{given}");
        let now = vars(&[("PATH", "/bin"), ("TOKEN", "secret"), ("EMPTY", ""), ("MODE", "slow"), ("OUT_DIR", "/o")]);
        assert_eq!(added_env(&given, now.clone()), ["MODE", "OUT_DIR"]);
        assert_eq!(added_env("", now).len(), 5);
        // The name ends where the value starts.
        assert_eq!(added_env(&describe_env(vars(&[("AB", "C")])), vars(&[("A", "BC")])), ["A"]);
    }

    #[test]
    fn test_a_description_does_not_depend_on_the_order() {
        assert_eq!(describe_env(vars(&[("A", "1"), ("B", "2")])), describe_env(vars(&[("B", "2"), ("A", "1")])));
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_takes_a_name_in_any_case() {
        assert_eq!(added_env(&describe_env(vars(&[("Path", "/bin")])), vars(&[("PATH", "/bin")])), Vec::<String>::new());
    }
}
