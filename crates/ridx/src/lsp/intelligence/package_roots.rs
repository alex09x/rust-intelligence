/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The root files of the crates of a file's package: those of the index, and for a target that it does not have yet by the
//! package's `Cargo.toml` and the places Cargo looks at.

use crate::lsp::navigation::type_definition_parse::on_disk;
use ridx_format::WorkspaceIndex;
use ridx_syntax::lex;
use std::path::{Path, PathBuf};

/// Whether each crate of `file` has the standard library. Rustc writes `extern crate std;` at the root of one that does, and
/// the index has it. A module that the index does not have yet is taken for one of the package's library.
pub(super) fn has_std(ws: &WorkspaceIndex, file: &str) -> bool {
    let path = Path::new(file);
    let roots = indexed_roots(ws, path);
    let is_new_root = !roots.iter().any(|root| root == path) && is_root_by_place(path);
    if !is_new_root && !roots.is_empty() {
        return ws.declares_extern_crate(file, "std");
    }
    let root = if is_new_root { Some(path.to_path_buf()) } else { crate_root(path) };
    !root.and_then(|root| std::fs::read_to_string(root).ok()).is_some_and(|text| is_no_std(&text))
}

/// Whether `text`, that of a crate's root, has `#![no_std]`: not in a comment or a string.
fn is_no_std(text: &str) -> bool {
    let code: Vec<&str> = lex(text).iter().filter(|token| !token.is_trivia()).map(|token| token.text(text)).collect();
    code.windows(5).any(|tokens| tokens == ["#", "!", "[", "no_std", "]"])
}

/// Whether `file` is the root of a crate, so that `super` names no module from it: of one of its package's crates (a
/// library, a binary, an example, a test, a bench or the build script), or a file of no package (`rustc file.rs`).
pub(super) fn is_crate_root(ws: Option<&WorkspaceIndex>, file: &Path) -> bool {
    ws.is_some_and(|ws| indexed_roots(ws, file).iter().any(|root| root == file)) || is_root_by_place(file)
}

fn indexed_roots(ws: &WorkspaceIndex, file: &Path) -> Vec<PathBuf> {
    ws.crate_root_files(&file.to_string_lossy()).into_iter().map(on_disk).collect()
}

fn is_root_by_place(file: &Path) -> bool {
    let Some(dir) = package_dir(file) else { return true };
    let conventional = matches!(place_in(dir, file).as_slice(), ["build.rs"] | ["examples" | "tests" | "benches", _] | ["examples" | "tests" | "benches", _, "main.rs"]);
    conventional || lib_root(file).as_deref() == Some(file) || bin_root_of(file).is_some() || declared_targets(dir).iter().any(|(_, path)| path == file)
}

/// The root file of the package above `file`: its library's, else `src/main.rs`.
pub(super) fn crate_root(file: &Path) -> Option<PathBuf> {
    lib_root(file).or_else(|| Some(package_dir(file)?.join("src/main.rs")).filter(|p| p.is_file()))
}

/// The library root of the package above `file`: its `Cargo.toml`'s `[lib] path`, else `src/lib.rs`.
pub(super) fn lib_root(file: &Path) -> Option<PathBuf> {
    let dir = package_dir(file)?;
    let declared = declared_targets(dir).into_iter().find(|(table, _)| table == "lib").map(|(_, path)| path);
    [declared, Some(dir.join("src/lib.rs"))].into_iter().flatten().find(|p| p.is_file())
}

/// `file` itself when it is the root of a binary target: `src/main.rs`, `src/bin/<name>.rs`, `src/bin/<name>/main.rs`,
/// or the `path` of a `[[bin]]` of the package's `Cargo.toml`; `None` for a module of a binary.
pub(super) fn bin_root_of(file: &Path) -> Option<PathBuf> {
    let dir = package_dir(file)?;
    let conventional = match place_in(dir, file).as_slice() {
        ["src", "main.rs"] | ["src", "bin", _, "main.rs"] => true,
        ["src", "bin", file] => file.ends_with(".rs"),
        _ => false,
    };
    let is_declared = || declared_targets(dir).iter().any(|(table, path)| table == "bin" && path == file);
    (conventional || is_declared()).then(|| file.to_path_buf())
}

fn package_dir(file: &Path) -> Option<&Path> {
    file.ancestors().skip(1).find(|d| d.join("Cargo.toml").is_file())
}

/// The names on the way from `dir` to `file`.
fn place_in<'p>(dir: &Path, file: &'p Path) -> Vec<&'p str> {
    file.strip_prefix(dir).map(|place| place.iter().filter_map(|name| name.to_str()).collect()).unwrap_or_default()
}

/// The root file of each target that the manifest of the package `dir` gives a `path`, with the table it does so in.
fn declared_targets(dir: &Path) -> Vec<(String, PathBuf)> {
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    targets_of(&manifest).into_iter().map(|(table, path)| (table.to_string(), dir.join(path))).collect()
}

/// `(table, path)` of each `[lib]`, `[[bin]]`, `[[example]]`, `[[test]]` and `[[bench]]` of `manifest` that has a `path`.
fn targets_of(manifest: &str) -> Vec<(&str, &str)> {
    let mut table = "";
    let mut targets = Vec::new();
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            table = line.trim_start_matches('[').split(']').next().unwrap_or_default().trim();
        }
        if !matches!(table, "lib" | "bin" | "example" | "test" | "bench") {
            continue;
        }
        let value = line.strip_prefix("path").and_then(|rest| rest.trim_start().strip_prefix('=')).map(str::trim_start);
        // What follows the closing quote can be a comment.
        let path = value.and_then(|value| ['"', '\''].into_iter().find_map(|quote| value.strip_prefix(quote)?.split(quote).next()));
        targets.extend(path.map(|path| (table, path)));
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_paths_of_targets_are_read_from_their_tables() {
        let manifest = "\
[package]
name = \"app\"

[lib] # The library.
path = \"src/app.rs\" # Not `src/lib.rs`.

[dependencies.base]
path = \"../base\"

[[bin]]
name = \"tool\"
path='tools/main.rs'

[[bin]]
name = \"other\"

[[ test ]]
path  =  \"checks/all.rs\"
";
        assert_eq!(targets_of(manifest), [("lib", "src/app.rs"), ("bin", "tools/main.rs"), ("test", "checks/all.rs")]);
        assert_eq!(targets_of(""), []);
    }

    #[test]
    fn an_attribute_tells_that_a_crate_has_no_std() {
        assert!(is_no_std("//! Bare.\n#![no_std]\n") && is_no_std("#! [ no_std ] // Bare.\nmod a;\n"));
        for with_std in ["// Once `#![no_std]`.\n", "/* #![no_std] */\n", "const TEXT: &str = \"#![no_std]\";\n", "#![cfg_attr(not(feature = \"std\"), no_std)]\n"] {
            assert!(!is_no_std(with_std), "{with_std}");
        }
    }

    #[test]
    fn a_file_is_a_root_by_its_place_or_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        for name in ["src/app.rs", "src/lib.rs", "src/part.rs", "tools/main.rs", "tools/part.rs", "checks/all.rs", "examples/show.rs", "src/bin/x/main.rs"] {
            std::fs::create_dir_all(file(name).parent().unwrap()).unwrap();
            std::fs::write(file(name), "").unwrap();
        }
        std::fs::write(file("Cargo.toml"), "[lib]\npath = './src/app.rs'\n[[bin]]\npath = \"tools/main.rs\" # Why there?\n[[test]]\npath = \"checks/all.rs\"\n").unwrap();
        for root in ["src/app.rs", "tools/main.rs", "checks/all.rs", "examples/show.rs", "src/bin/x/main.rs", "build.rs"] {
            assert!(is_crate_root(None, &file(root)), "{root}");
        }
        for module in ["src/lib.rs", "src/part.rs", "tools/part.rs"] {
            assert!(!is_crate_root(None, &file(module)), "{module}");
        }
        assert_eq!(lib_root(&file("tools/part.rs")), Some(file("src/app.rs")));
        assert_eq!(bin_root_of(&file("tools/main.rs")), Some(file("tools/main.rs")));
        assert_eq!(bin_root_of(&file("checks/all.rs")), None);
    }
}
