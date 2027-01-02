/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Cargo configuration discovery, home resolution, and workspace manifest collection.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What every command of Cargo runs: the program that `RIDX_CARGO` names, or the `cargo` of `PATH`. `CARGO` is not read. Cargo sets it for all
/// that it starts, to the program of one toolchain, and the index needs the toolchain of its driver.
pub fn program() -> std::ffi::OsString {
    std::env::var_os("RIDX_CARGO").filter(|path| !path.is_empty()).unwrap_or_else(|| "cargo".into())
}

/// Has `cargo` read the workspace of `manifest`, with the `.cargo/config.toml` of that: Cargo looks for it from the current folder, which can be another one. It
/// can put other sources in place of the registries, and without these there is no answer. The toolchain is that of the driver, whatever the folder asks for.
pub(crate) fn of_manifest(cargo: &mut Command, manifest: &Path) {
    let manifest = std::path::absolute(manifest).unwrap_or_else(|_| manifest.to_path_buf());
    cargo.arg("--manifest-path").arg(&manifest);
    if let Some(folder) = manifest.parent().filter(|folder| folder.is_dir()) {
        cargo.current_dir(folder);
    }
    with_driver_toolchain(cargo);
}

fn with_driver_toolchain(cargo: &mut Command) {
    if let Some(toolchain) = driver_toolchain().filter(|_| std::env::var_os("RUSTUP_TOOLCHAIN").is_none()) {
        cargo.env("RUSTUP_TOOLCHAIN", toolchain);
    }
}

/// Has the packages compiled that ask for a newer rustc than the one in use.
pub(crate) const ANY_RUST_VERSION: &str = "--ignore-rust-version";

/// What to say when a package asks for the Rust version `asked`, and the compiler of the driver is an older one. It is the one that ridx was
/// built with too.
pub(super) fn older_driver(asked: Option<&str>) -> Option<String> {
    older_than(asked?, option_env!("RIDX_BUILD_RUSTC_VERSION")?)
}

fn older_than(asked: &str, own: &str) -> Option<String> {
    (version_of(own)? < version_of(asked)?).then(|| {
        format!(
            "the workspace asks for Rust {asked}, and ridx-driver has the compiler of {own}. Code that needs the newer one is indexed as far as it compiles. \
             To have all of it, build ridx and ridx-driver with Rust {asked}: https://github.com/alex09x/rust-intelligence#install"
        )
    })
}

/// The numbers of `1.100.1` and `1.100.1-nightly`. Of `1.100` the last one is 0.
pub(super) fn version_of(text: &str) -> Option<[u32; 3]> {
    let mut numbers = [0; 3];
    for (at, part) in text.split('-').next()?.split('.').enumerate() {
        *numbers.get_mut(at)? = part.parse().ok()?;
    }
    Some(numbers)
}

pub fn resolve_cargo_home() -> Option<PathBuf> {
    resolve_cargo_home_with(std::env::var("CARGO_HOME").ok().as_deref(), std::env::var("HOME").ok().as_deref())
}

pub fn resolve_cargo_home_with(cargo_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(cargo_home) = cargo_home {
        let p = PathBuf::from(cargo_home.trim());
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    if let Some(home) = home {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join(".cargo"));
        }
    }
    #[cfg(windows)]
    if let Ok(userprofile) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(userprofile.trim()).join(".cargo");
        if !userprofile.trim().is_empty() {
            return Some(p);
        }
    }
    None
}

pub fn find_cargo_configs(work_dir: &Path) -> Vec<PathBuf> {
    find_cargo_configs_with_home(work_dir, resolve_cargo_home().as_deref())
}

pub fn find_cargo_configs_with_home(work_dir: &Path, cargo_home: Option<&Path>) -> Vec<PathBuf> {
    let mut configs = Vec::new();
    let mut cur = Some(work_dir);
    while let Some(dir) = cur {
        for name in [".cargo/config.toml", ".cargo/config"] {
            let p = dir.join(name);
            if p.is_file() && !configs.contains(&p) {
                configs.push(p);
            }
        }
        cur = dir.parent();
    }
    if let Some(home_dir) = cargo_home {
        for name in ["config.toml", "config"] {
            let p = home_dir.join(name);
            if p.is_file() && !configs.contains(&p) {
                configs.push(p);
            }
        }
    }
    configs
}

/// The target Cargo builds for when it is given none, `None` for the host.
pub fn default_target(work_dir: &Path) -> Option<String> {
    let configured = || find_cargo_configs(work_dir).iter().find_map(|cfg| extract_config_target(&std::fs::read_to_string(cfg).ok()?));
    std::env::var("CARGO_BUILD_TARGET").ok().or_else(configured)
}

pub fn extract_config_target(content: &str) -> Option<String> {
    let mut in_build = false;
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_build = line == "[build]";
            continue;
        }
        if in_build {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "target" {
                    let v = v.trim().trim_matches('"').trim_matches('\'').trim();
                    if !v.is_empty() {
                        return Some(v.to_string());
                    }
                }
            }
        }
    }
    None
}

/// The names of the variables the `[env]` table of Cargo's configuration sets for the crates of `work_dir`. Cargo says
/// how it merged its files, with a command it calls unstable; without its answer there are none.
pub fn config_env_names(work_dir: &Path) -> Vec<String> {
    if find_cargo_configs(work_dir).is_empty() {
        return Vec::new();
    }
    let mut cargo = Command::new(program());
    cargo.args(["config", "get", "env", "--format", "json-value", "-Zunstable-options"]).current_dir(work_dir).env("RUSTC_BOOTSTRAP", "1");
    with_driver_toolchain(&mut cargo);
    let table = cargo.output().ok().and_then(|out| serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&out.stdout).ok());
    table.into_iter().flatten().map(|(name, _)| name).collect()
}

pub fn collect_all_workspace_manifests(dir: &Path, manifests: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                if p.file_name().and_then(|s| s.to_str()) == Some("Cargo.toml") {
                    manifests.push(p);
                }
            } else if p.is_dir() {
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if name != "target" && name != ".git" && !name.starts_with('.') {
                    collect_all_workspace_manifests(&p, manifests);
                }
            }
        }
    }
}

/// The rustup toolchain `ridx-driver` was built against (`1.101.0-aarch64-apple-darwin`), from the sysroot recorded
/// at build time. The driver compiles with that toolchain's `librustc_driver` only, so `cargo check` must run on it
/// even in a workspace whose `rust-toolchain.toml` pins another.
pub fn driver_toolchain() -> Option<String> {
    toolchain_of_sysroot_lib(build_sysroot_lib()?.to_str()?)
}

/// `<rustup home>/toolchains/<name>/lib` → `<name>`; `None` for a sysroot outside rustup.
pub(crate) fn toolchain_of_sysroot_lib(lib: &str) -> Option<String> {
    let lib = std::path::Path::new(lib);
    lib.parent().is_some_and(|t| t.is_dir()).then(|| toolchain_name_of_lib(lib)).flatten()
}

/// The toolchain name a rustup sysroot `lib` path carries, whether or not it exists on this machine.
fn toolchain_name_of_lib(lib: &std::path::Path) -> Option<String> {
    let toolchain = lib.parent()?;
    (lib.file_name()? == "lib" && toolchain.parent()?.file_name()? == "toolchains").then(|| toolchain.file_name()?.to_str().map(str::to_string)).flatten()
}

/// Use the same pinned compiler as Cargo under the active rustup home. The
/// build machine's copy may still exist but lack a target installed here.
pub(crate) fn build_sysroot_lib() -> Option<std::path::PathBuf> {
    let recorded = option_env!("RIDX_BUILD_SYSROOT_LIB").filter(|s| !s.is_empty())?;
    let set = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
    // Windows has no HOME as a rule: rustup lives under %USERPROFILE%\.rustup there.
    let home = set("RUSTUP_HOME").or_else(|| set("HOME").or_else(|| set("USERPROFILE")).map(|h| h.join(".rustup")));
    relocate_sysroot_lib(recorded, home.as_deref())
}

pub(crate) fn relocate_sysroot_lib(recorded: &str, rustup_home: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let recorded = std::path::Path::new(recorded);
    if let (Some(home), Some(name)) = (rustup_home, toolchain_name_of_lib(recorded)) {
        let lib = home.join("toolchains").join(name).join("lib");
        if lib.is_dir() {
            return Some(lib);
        }
    }
    recorded.is_dir().then(|| recorded.to_path_buf())
}

/// What to tell a user whose machine lacks the toolchain a release binary was built with: `ridx-driver` cannot load
/// that compiler, and `cargo check` then only said its wrapper exited with status 127 (found checking the editor
/// integrations: a project indexed with no message but "cargo check exited with status 101"). `None` when it is here.
pub fn missing_driver_toolchain() -> Option<String> {
    let recorded = option_env!("RIDX_BUILD_SYSROOT_LIB").filter(|s| !s.is_empty())?;
    build_sysroot_lib().is_none().then(|| missing_toolchain_message(recorded)).flatten()
}

pub(crate) fn missing_toolchain_message(recorded: &str) -> Option<String> {
    let name = toolchain_name_of_lib(std::path::Path::new(recorded))?;
    let version = name.split('-').next().filter(|v| v.starts_with(|c: char| c.is_ascii_digit())).unwrap_or(&name);
    Some(format!(
        "Rust {version} is not installed, and ridx-driver runs inside that compiler (your projects keep their own toolchain): \
         rustup toolchain install {version} --profile minimal --component rust-src"
    ))
}

/// The variables a process loading `ridx-driver` takes the value of [`compute_sysroot_ld_path`] in: the loader's
/// search path for the compiler's shared libraries. Windows looks for DLLs on `PATH`.
pub fn library_path_vars() -> &'static [&'static str] {
    if cfg!(windows) {
        &["PATH"]
    } else {
        &["LD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"]
    }
}

/// Where the compiler's shared libraries are, ahead of the search path already set: the sysroot's `lib`, or its
/// `bin` on Windows, where `rustc_driver-*.dll` sits.
pub fn compute_sysroot_ld_path() -> Option<String> {
    // Prefer the toolchain sysroot recorded when `ridx`/`ridx-driver` was built so CWD
    // outside the workspace cannot resolve a different rustup toolchain whose libLLVM
    // collides with `librustc_driver`.
    let lib = build_sysroot_lib().or_else(|| {
        let out = std::process::Command::new("rustc").args(["--print", "sysroot"]).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let sysroot = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Some(std::path::PathBuf::from(sysroot).join("lib"))
    })?;
    let dir = if cfg!(windows) { lib.with_file_name("bin") } else { lib };
    let existing = std::env::var_os(library_path_vars()[0]).filter(|v| !v.is_empty());
    let joined = std::env::join_paths(std::iter::once(dir).chain(existing.iter().flat_map(std::env::split_paths))).ok()?;
    Some(joined.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::{relocate_sysroot_lib, toolchain_of_sysroot_lib};

    #[test]
    fn a_workspace_for_a_newer_compiler_is_told_which_one_the_driver_has() {
        for (asked, own, is_older) in [
            ("1.100.1", "1.100.0", true),
            ("1.101", "1.100.9", true),
            ("1.103", "1.102.0-nightly", true),
            ("1.100", "1.100.0", false),
            ("1.99.3", "1.100.0", false),
            ("1.102", "1.102.0-nightly", false),
        ] {
            assert_eq!(super::older_than(asked, own).is_some(), is_older, "{asked} {own}");
        }
        let own = env!("RIDX_BUILD_RUSTC_VERSION");
        let told = super::older_driver(Some("1.999.1")).expect("the driver has an older one");
        assert!(told.contains("Rust 1.999.1") && told.contains(&format!("the compiler of {own}.")), "{told}");
        assert!(super::older_driver(Some("1.56")).is_none() && super::older_driver(None).is_none());
    }

    #[test]
    fn test_the_driver_toolchain_is_read_off_a_rustup_sysroot() {
        let home = tempfile::tempdir().unwrap();
        let lib = home.path().join("toolchains/1.98.1-aarch64-apple-darwin/lib");
        std::fs::create_dir_all(&lib).unwrap();
        assert_eq!(toolchain_of_sysroot_lib(lib.to_str().unwrap()).as_deref(), Some("1.98.1-aarch64-apple-darwin"));
        let custom = home.path().join("my-rust/lib");
        std::fs::create_dir_all(&custom).unwrap();
        assert_eq!(toolchain_of_sysroot_lib(custom.to_str().unwrap()), None, "a sysroot outside rustup names no toolchain");
    }

    #[test]
    fn test_a_binary_built_elsewhere_finds_its_toolchain_under_this_rustup_home() {
        let home = tempfile::tempdir().unwrap();
        let built_on = "/nonexistent-build-host/.rustup/toolchains/1.98.1-x86_64-unknown-linux-gnu/lib";
        assert_eq!(relocate_sysroot_lib(built_on, Some(home.path())), None, "the toolchain is not installed here");
        let here = home.path().join("toolchains/1.98.1-x86_64-unknown-linux-gnu/lib");
        std::fs::create_dir_all(&here).unwrap();
        assert_eq!(relocate_sysroot_lib(built_on, Some(home.path())), Some(here.clone()));
        assert_eq!(relocate_sysroot_lib(here.to_str().unwrap(), None), Some(here), "the recorded path is used where it exists");
        assert_eq!(relocate_sysroot_lib("/opt/my-rust/lib", Some(home.path())), None, "a sysroot outside rustup is not relocated");
    }

    #[test]
    fn the_active_rustup_home_supplies_the_drivers_cross_targets() {
        let build = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let toolchain = "toolchains/1.100.0-x86_64-unknown-linux-gnu/lib";
        let recorded = build.path().join(toolchain);
        let current = runtime.path().join(toolchain);
        std::fs::create_dir_all(&recorded).unwrap();
        std::fs::create_dir_all(current.join("rustlib/aarch64-linux-android")).unwrap();
        assert_eq!(relocate_sysroot_lib(recorded.to_str().unwrap(), Some(runtime.path())), Some(current));
    }

    #[test]
    fn test_a_missing_toolchain_is_named_with_the_command_installing_it() {
        let message = super::missing_toolchain_message("/home/runner/.rustup/toolchains/1.98.1-x86_64-unknown-linux-gnu/lib").unwrap();
        assert!(message.starts_with("Rust 1.98.1 is not installed"), "{message}");
        assert!(message.ends_with("rustup toolchain install 1.98.1 --profile minimal --component rust-src"), "{message}");
        assert_eq!(super::missing_toolchain_message("/opt/my-rust/lib"), None, "a sysroot outside rustup names no toolchain to install");
    }
}
