/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The sources of libraries: of the dependencies and the standard library. The index has the items of a library, and nothing of where its own
//! code uses them. For the questions about such a file its text is new, like that of a file that is left out (see [`super::left_out`]).

use std::path::{Path, PathBuf};

use ridx_format::{canonicalize_cached, WorkspaceIndex};

use super::v5_db::LiveState;
use crate::lsp::navigation::type_definition_parse::sysroot_rust_src;

/// Where the toolchain has the sources of the library `name`, `core` say.
pub(super) fn folder_in_toolchain(name: &str) -> Option<PathBuf> {
    let folder = sysroot_rust_src()?.join("library").join(name);
    folder.is_dir().then_some(folder)
}

/// The number of the one of `folders` that `file`, a path without links, is in: of two in each other the inner one.
pub(crate) fn closest_folder<'a>(folders: impl Iterator<Item = Option<&'a Path>>, file: &Path) -> Option<usize> {
    let around = folders.enumerate().filter_map(|(at, folder)| Some((at, canonicalize_cached(folder?)))).filter(|(_, folder)| file.starts_with(folder));
    around.max_by_key(|(_, folder)| folder.as_os_str().len()).map(|(at, _)| at)
}

/// The unit of the library that `file`, a path without links, is a source of.
pub(super) fn library_with(ws: &WorkspaceIndex, state: &mut LiveState, file: &Path) -> Option<usize> {
    if let Some(known) = state.library_of.get(file) {
        return *known;
    }
    let found = find_library(ws, state, file);
    state.library_of.insert(file.to_path_buf(), found);
    found
}

fn find_library(ws: &WorkspaceIndex, state: &mut LiveState, file: &Path) -> Option<usize> {
    let is_library = |unit: &usize| state.metas[*unit].is_dependency || state.metas[*unit].is_sysroot;
    let known: Vec<usize> = ws.resolved_reader_file_ids(file.to_str()?).into_iter().map(|(unit, _)| unit).collect();
    if !known.iter().all(is_library) {
        return None;
    }
    // One that the crate leaves out, for another platform or a feature that is off, is known by its folder.
    let folders = state.metas.iter().map(|meta| meta.source_root.as_deref());
    let unit = known.first().copied().or_else(|| closest_folder(folders, file).filter(is_library))?;
    state.ensure_meta(ws, unit);
    Some(unit)
}
