/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The path by which a `use` reaches an item of the standard library.

use super::package_roots::is_no_std;
use crate::lsp::editing::public_path::public_path;
use crate::lsp::navigation::type_definition_parse::sysroot_rust_src;
use ridx_format::{StdNames, WorkspaceIndex, WorkspaceSymbol};
use std::path::{Path, PathBuf};

/// The standard library as the crate of one file names it.
pub(super) struct StdImports<'a> {
    names: StdNames<'a>,
    /// Where the sources of std, core and alloc are.
    library: Option<PathBuf>,
    has_std: bool,
    has_alloc: bool,
}

impl<'a> StdImports<'a> {
    pub(super) fn for_file(ws: &'a WorkspaceIndex, file: &str) -> Self {
        Self {
            names: ws.std_names(),
            library: sysroot_rust_src().map(|src| src.join("library")),
            has_std: !is_no_std(Path::new(file)) || ws.declares_extern_crate(file, "std"),
            has_alloc: ws.declares_extern_crate(file, "alloc"),
        }
    }

    /// The path a `use` of `s`, the item at `full`, writes: through std, which has all that is stable in core and alloc,
    /// sometimes in a module of its own (`std::io::ErrorKind`, while the module `core::io` is unstable). A `#![no_std]`
    /// crate goes through the crate that defines the item. Nothing is imported from a prelude, which has it from elsewhere.
    pub(super) fn path_of(&self, s: &WorkspaceSymbol<'_>, full: &str) -> Option<String> {
        let (krate, _) = full.split_once("::").filter(|(_, rest)| !rest.starts_with("prelude::"))?;
        let path = public_path(&self.library.as_ref()?.join(krate).join("src/lib.rs"), full)?;
        match krate {
            "std" => self.has_std.then_some(path),
            _ if self.has_std => {
                // What alloc exports of core has the path of the original for a signature.
                let original = s.signature.filter(|sig| sig.starts_with("core::") || sig.starts_with("alloc::")).unwrap_or(full);
                self.names.of_item(original).map(str::to_string).or_else(|| self.names.through_module(&path))
            }
            _ => (krate == "core" || self.has_alloc).then_some(path),
        }
    }
}
