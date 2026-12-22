/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The variables a unit is compiled with again without Cargo (the direct path, a session): those Cargo set for it, which
//! `env!` and procedural macros read. The rest of the environment is not recorded. A later compile inherits it as
//! Cargo's did, and it holds the user's secrets (`CARGO_REGISTRY_TOKEN`).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

/// The variables of the environment `vars` that Cargo set for the unit: its own, those `ridx_format::UNIT_ENV` names,
/// and those of the package's build script.
pub(super) fn set_by_cargo(vars: impl Iterator<Item = (OsString, OsString)>) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = vars.filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?))).collect();
    let named = env.get(ridx_format::UNIT_ENV).cloned().unwrap_or_default();
    env.retain(|name, _| is_cargos(name) || named.split(',').any(|n| n == name));
    if let Some(out_dir) = env.get("OUT_DIR").cloned() {
        env.extend(of_build_script(Path::new(&out_dir)));
    }
    // A build script can set any variable; one of ridx's own would send the next compile elsewhere.
    env.retain(|name, _| !ridx_format::is_run_variable(name));
    env
}

/// Whether `name` is a variable Cargo sets for the crates it compiles, or says where it keeps its files. Not every
/// `CARGO_` one is: the others configure Cargo itself, and `CARGO_MAKEFLAGS` names the jobserver of one run (at random
/// on Windows, where every unit looked changed on the next run).
fn is_cargos(name: &str) -> bool {
    const NAMES: [&str; 7] = ["CARGO", "CARGO_CRATE_NAME", "CARGO_HOME", "CARGO_PRIMARY_PACKAGE", "CARGO_TARGET_DIR", "CARGO_TARGET_TMPDIR", "OUT_DIR"];
    NAMES.contains(&name) || ["CARGO_BIN_", "CARGO_MANIFEST_", "CARGO_PKG_"].iter().any(|prefix| name.starts_with(prefix))
}

/// The variables the build script behind `out_dir` set (`cargo::rustc-env`), from what it printed: Cargo keeps that
/// beside the directory, in `run/stdout`, before 1.100 in `output`.
fn of_build_script(out_dir: &Path) -> Vec<(String, String)> {
    let printed = ["run/stdout", "output"].iter().find_map(|file| std::fs::read(out_dir.parent()?.join(file)).ok()).unwrap_or_default();
    let set = |line: &str| {
        let line = line.trim();
        let (name, value) = line.strip_prefix("cargo::rustc-env=").or_else(|| line.strip_prefix("cargo:rustc-env="))?.split_once('=')?;
        Some((name.to_string(), value.to_string()))
    };
    String::from_utf8_lossy(&printed).lines().filter_map(set).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded(vars: &[(&str, &str)]) -> Vec<(String, String)> {
        set_by_cargo(vars.iter().map(|(name, value)| (name.into(), value.into()))).into_iter().collect()
    }

    fn pairs(vars: &[(&str, &str)]) -> Vec<(String, String)> {
        vars.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn test_what_cargo_sets_is_recorded_and_the_users_own_is_not() {
        let cargos = [
            ("CARGO", "/bin/cargo"),
            ("CARGO_BIN_EXE_tool", "/t/tool"),
            ("CARGO_CRATE_NAME", "w"),
            ("CARGO_HOME", "/home/.cargo"),
            ("CARGO_MANIFEST_DIR", "/w"),
            ("CARGO_PKG_VERSION", "0.1.0"),
            ("CARGO_PRIMARY_PACKAGE", "1"),
            ("CARGO_TARGET_TMPDIR", "/t/tmp"),
        ];
        let users = [
            ("CARGO_HTTP_PROXY", "user:password@proxy"),
            ("CARGO_MAKEFLAGS", "--jobserver-auth=3,4"),
            ("CARGO_REGISTRIES_MINE_TOKEN", "secret"),
            ("CARGO_REGISTRY_TOKEN", "secret"),
            ("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER", "run"),
            ("CARGO_TOKEN", "secret"),
            ("DEFMT_LOG", "info"),
            ("HOST", "the-users-machine"),
            ("PATH", "/bin"),
            ("RIDX_OUT_DIR", "/w/target/ridx"),
        ];
        assert_eq!(recorded(&[cargos.as_slice(), users.as_slice()].concat()), pairs(&cargos));
        // Named: the `[env]` table of Cargo's configuration, or what a compile without Cargo was given.
        let named = [("DEFMT_LOG", "info"), (ridx_format::UNIT_ENV, "DEFMT_LOG,NOT_SET,RIDX_OUT_DIR"), ("RIDX_OUT_DIR", "/w/target/ridx"), ("PATH", "/bin")];
        assert_eq!(recorded(&named), pairs(&[("DEFMT_LOG", "info")]));
    }

    #[test]
    fn test_what_a_build_script_set_is_read_where_cargo_keeps_it() {
        let printed = "cargo::rustc-env=BUILT_AT=1 = 2\nnot for cargo\n  cargo:rustc-env=RIDX_BUILD_COMMIT=abc\ncargo:rustc-cfg=x\ncargo::rustc-env=RIDX_OUT_DIR=/elsewhere\n";
        for file in ["run/stdout", "output"] {
            let dir = std::env::temp_dir().join(format!("ridx_unit_env_{}", std::process::id()));
            let (out, path) = (dir.join("out").display().to_string(), dir.join(file));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, [printed.as_bytes(), b"\xff not utf-8\n"].concat()).unwrap();
            let env = recorded(&[("OUT_DIR", &out)]);
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(env, pairs(&[("BUILT_AT", "1 = 2"), ("OUT_DIR", &out), ("RIDX_BUILD_COMMIT", "abc")]), "{file}");
        }
        assert_eq!(recorded(&[("OUT_DIR", "/nowhere/out")]), pairs(&[("OUT_DIR", "/nowhere/out")]));
    }

    /// `std::env::vars` panics on it.
    #[cfg(unix)]
    #[test]
    fn test_a_variable_that_is_not_utf8_is_left_out() {
        use std::os::unix::ffi::OsStringExt;
        let vars = [(OsString::from("CARGO_PKG_NAME"), OsString::from("w")), (OsString::from("CARGO_PKG_AUTHORS"), OsString::from_vec(vec![0xff]))];
        assert_eq!(set_by_cargo(vars.into_iter()).into_keys().collect::<Vec<_>>(), ["CARGO_PKG_NAME"]);
    }
}
