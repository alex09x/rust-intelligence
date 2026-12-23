/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The root files of the crates of a file's package, by its `Cargo.toml` and the places Cargo looks at.

use crate::lsp::navigation::type_definition_parse::on_disk;
use ridx_format::WorkspaceIndex;
use std::path::{Path, PathBuf};

/// Whether a crate of `file` is `#![no_std]`. The index tells which target a module is part of; one that it does not have
/// yet is taken for a module of the package's library.
pub(super) fn is_no_std(ws: &WorkspaceIndex, file: &str) -> bool {
    let path = Path::new(file);
    let mut roots = if is_crate_root(path) { vec![path.to_path_buf()] } else { ws.crate_root_files(file).into_iter().map(on_disk).collect() };
    if roots.is_empty() {
        roots.extend(crate_root(path));
    }
    roots.iter().any(|root| std::fs::read_to_string(root).is_ok_and(|text| text.contains("#![no_std]")))
}

/// Whether `file` is the root of a crate, so that `super` names no module from it: of one of its package's crates (a
/// library, a binary, an example, a test, a bench or the build script), or a file of no package (`rustc file.rs`).
pub(super) fn is_crate_root(file: &Path) -> bool {
    let Some(dir) = package_dir(file) else { return true };
    let conventional = file.strip_prefix(dir).is_ok_and(|rel| {
        let parts: Vec<_> = rel.iter().filter_map(|p| p.to_str()).collect();
        matches!(parts.as_slice(), ["build.rs"] | ["examples" | "tests" | "benches", _] | ["examples" | "tests" | "benches", _, "main.rs"])
    });
    conventional || lib_root(file).as_deref() == Some(file) || bin_root_of(file).is_some()
}

/// The root file of the package above `file`: its library's, else `src/main.rs`.
pub(super) fn crate_root(file: &Path) -> Option<PathBuf> {
    lib_root(file).or_else(|| Some(package_dir(file)?.join("src/main.rs")).filter(|p| p.is_file()))
}

fn package_dir(file: &Path) -> Option<&Path> {
    file.ancestors().skip(1).find(|d| d.join("Cargo.toml").is_file())
}

/// The library root of the package above `file`: its `Cargo.toml`'s `[lib] path`, else `src/lib.rs`.
pub(super) fn lib_root(file: &Path) -> Option<PathBuf> {
    let dir = package_dir(file)?;
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    let lib_path = manifest.split("[lib]").nth(1).and_then(|sec| {
        let sec = sec.split("\n[").next().unwrap_or(sec);
        sec.lines().find_map(|l| l.trim().strip_prefix("path").map(str::trim).and_then(|v| v.strip_prefix('=')).map(|v| v.trim().trim_matches('"').to_string()))
    });
    [lib_path.map(|p| dir.join(p)), Some(dir.join("src/lib.rs"))].into_iter().flatten().find(|p| p.is_file())
}

/// `file` itself when it is the root of a binary target: `src/main.rs`, `src/bin/<name>.rs`, `src/bin/<name>/main.rs`,
/// or the `path` of a `[[bin]]` of the package's `Cargo.toml`; `None` for a module of a binary.
pub(super) fn bin_root_of(file: &Path) -> Option<PathBuf> {
    let dir = package_dir(file)?;
    let rel = file.strip_prefix(dir).ok()?.to_string_lossy().replace('\\', "/");
    let parts: Vec<&str> = rel.split('/').collect();
    let conventional = rel == "src/main.rs" || matches!(parts.as_slice(), ["src", "bin", f] if f.ends_with(".rs")) || matches!(parts.as_slice(), ["src", "bin", _, "main.rs"]);
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    let declared = manifest.split("[[bin]]").skip(1).any(|sec| {
        let sec = sec.split("\n[").next().unwrap_or(sec);
        sec.lines()
            .filter_map(|l| l.trim().strip_prefix("path")?.trim().strip_prefix('=').map(|v| v.trim().trim_matches('"').trim_start_matches("./").to_string()))
            .any(|p| p == rel)
    });
    (conventional || declared).then(|| file.to_path_buf())
}
