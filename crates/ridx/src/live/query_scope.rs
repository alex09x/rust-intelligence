/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names that can be written at a place without a path, and what each stands for.

use std::collections::HashSet;
use std::path::Path;

use ridx_format::{DefKind, WorkspaceIndex};
use ridx_syntax::name_res::{BindingOrigin, FileId};

use super::query_loc::map_item_kind_to_def_kind;
use super::query_name::{declared, NameTarget};
use super::query_state::LiveEngine;
use super::v5_db::RidxV5ItemDb;

/// A name of a module or of a block: of an item it declares, or one that a `use` in it brings in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeName {
    /// As it is written there, without `r#`: a `use … as other` has its own.
    pub name: String,
    pub kind: DefKind,
    pub target: NameTarget,
    /// A `use …::*` brings it in, and a `use` of another item called so would go before it.
    pub is_from_glob: bool,
}

/// The names that `is_wanted` of the blocks and the module around the byte `at` of the file asked about, the closest first. A
/// name that a `use` brings in for a type and for a function is there twice. The prelude's names are not among them.
pub(super) fn query_names_in_scope(
    ws: &WorkspaceIndex,
    engine: &LiveEngine,
    r_idx: usize,
    (fid, canon): (FileId, &Path),
    at: u32,
    is_wanted: &dyn Fn(&str) -> bool,
) -> Option<Vec<ScopeName>> {
    let parsed = engine.parsed.as_ref()?;
    let (snap, mod_tree, dm) = engine.active_def_map(r_idx)?;
    let (st, db) = (parsed.tree(), RidxV5ItemDb::view(ws, &engine.src, &engine.state).reading(parsed));
    let module = dm.scope(mod_tree.unwrap_or(&snap.mod_tree).compiled_module_around(&db, &st, fid, at)?);
    let mut scopes = snap.names_of_blocks_around(&db, mod_tree, dm, fid, &st, at);
    scopes.push(module.entries.iter().map(|(name, &found)| (name.as_str().to_string(), found)).collect());
    let (mut names, mut taken): (Vec<ScopeName>, HashSet<(String, usize)>) = Default::default();
    for mut scope in scopes {
        scope.retain(|(name, _)| name != "_" && is_wanted(name));
        scope.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        for (name, found) in scope {
            for (namespace, binding) in [found.types, found.values, found.macros].into_iter().enumerate() {
                let Some(binding) = binding.filter(|b| matches!(b.origin, BindingOrigin::Glob | BindingOrigin::Explicit)) else { continue };
                let kind = map_item_kind_to_def_kind(binding.kind);
                // Of two items that globs bring in by one name neither can be named.
                if !taken.insert((name.clone(), namespace)) || kind == DefKind::Other || binding.ambiguous {
                    continue;
                }
                let Some(target) = declared(&db, dm, canon, parsed, &st, binding.def, binding.local) else { continue };
                // A struct and its constructor are one item.
                if !names.iter().rev().take_while(|known| known.name == name).any(|known| known.target == target) {
                    names.push(ScopeName { name: name.clone(), kind, target, is_from_glob: binding.origin == BindingOrigin::Glob });
                }
            }
        }
    }
    Some(names)
}
