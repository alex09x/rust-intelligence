/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in the declarations of a text. The other files of the crate need these, and nothing of the bodies.

use super::body_walk::FileResolver;
use super::crate_snapshot::CrateSnapshot;
use super::db::{FileId, ItemDb};
use super::def_map::CrateDefMap;
use super::mod_tree::ModuleTree;
use super::path_res::FileNameRes;
use crate::tree::SyntaxTree;

impl CrateSnapshot {
    /// Resolves the paths in the declarations of `st`, but not those in the bodies of functions, in values and in calls of macros.
    /// See [`Self::resolve_dirty_file_paths_into`].
    pub fn resolve_declarations_into(&self, db: &dyn ItemDb, new_mod_tree: Option<&ModuleTree>, def_map: &CrateDefMap, file: FileId, st: &SyntaxTree<'_>, out: &mut FileNameRes) {
        let mut ext_cache = self.ext_cache.borrow_mut();
        out.clear();
        out.file = file;
        let ribs = std::mem::take(&mut out.ribs);
        let mut resolver = FileResolver::new(def_map, db, new_mod_tree.unwrap_or(&self.mod_tree), &mut ext_cache, file, st, out, ribs);
        resolver.only_declarations = true;
        resolver.walk_file();
        out.ribs = resolver.ribs;
        out.finalize();
    }
}
