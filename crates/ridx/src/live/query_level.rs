/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names a module has already, for a `use` to be written in it.

use std::collections::HashSet;
use std::path::Path;

use ridx_format::{is_type_or_module, raw_names, DefKind, WorkspaceIndex};
use ridx_syntax::name_res::per_ns::{compute_vis_mod, is_descendant_or_eq};
use ridx_syntax::name_res::{extract_visibility, BindingOrigin, FileId, GlobalDefId};
use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::SyntaxKind;

use super::query::LiveDb;
use super::query_loc::map_item_kind_to_def_kind;
use super::query_name::{declared, NameTarget};
use super::query_state::LiveEngine;
use super::v5_db::RidxV5ItemDb;
use crate::overlay::OverlayManager;

/// The names of one module that a new `use` in it has to go with, each without `r#`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleLevel {
    /// What the module declares or imports by name: types and modules, values, macros.
    named: [HashSet<String>; 3],
    hidden_crates: HashSet<String>,
    /// The paths at which the items are declared that the prelude of the crate has.
    prelude: HashSet<String>,
}

impl ModuleLevel {
    /// Whether the item declared at `path` is in scope without a `use`, by the prelude: that of the crate's edition, and
    /// the one of core for a `#![no_std]` crate.
    pub fn has_in_prelude(&self, path: &str) -> bool {
        self.prelude.contains(path)
    }

    /// Whether the module declares or imports something called `name` where an item of the kind `kind` would have its
    /// name: a `use` of the item would be the second one (E0252, E0255). The constructor of a struct is a value.
    pub fn has(&self, name: &str, kind: DefKind) -> bool {
        let ([types, values, macros], name) = (&self.named, norm_ident(name));
        match kind {
            DefKind::Macro => macros.contains(name),
            DefKind::Struct => types.contains(name) || values.contains(name),
            kind if is_type_or_module(kind) => types.contains(name),
            _ => values.contains(name),
        }
    }

    /// Whether `name`, the name of a crate, stands for something else in the module, so that a path to the crate has to
    /// start with `::name`.
    pub fn hides_crate(&self, name: &str) -> bool {
        self.hidden_crates.contains(norm_ident(name))
    }
}

/// The level of the module around the byte `at` of the parsed file `fid`, as unit `r_idx` compiles it.
pub(super) fn query_module_level(ws: &WorkspaceIndex, engine: &LiveEngine, r_idx: usize, fid: FileId, at: u32) -> Option<ModuleLevel> {
    let parsed = engine.parsed.as_ref()?;
    let (snap, mod_tree, dm) = engine.active_def_map(r_idx)?;
    let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state);
    // Code that is not compiled is in no module, but has the prelude.
    let scope = mod_tree.unwrap_or(&snap.mod_tree).compiled_module_around(&db, parsed.tree(), fid, at).map(|module| dm.scope(module));
    let mut level = ModuleLevel::default();
    for (name, found) in scope.into_iter().flat_map(|scope| &scope.entries) {
        for (names, binding) in level.named.iter_mut().zip([found.types, found.values, found.macros]) {
            if binding.is_some_and(|b| b.origin == BindingOrigin::Explicit) {
                names.insert(name.as_str().to_string());
            }
        }
    }
    let hidden = dm.extern_prelude.iter().filter(|(name, (_, root))| scope.is_some_and(|scope| scope.get(name.as_str()).types.is_some_and(|b| b.def != *root)));
    level.hidden_crates = hidden.map(|(name, _)| name.as_str().to_string()).collect();
    let in_prelude = dm.prelude.values().flat_map(|found| [found.types, found.values, found.macros]).flatten();
    level.prelude = in_prelude.filter_map(|b| declared_at(ws, b.def)).map(str::to_string).collect();
    Some(level)
}

impl LiveDb {
    /// The path of the module around `byte_offset` from the root of its crate, `crate::user::tests`. None of code that is not compiled.
    pub fn module_path(&mut self, ws: &WorkspaceIndex, file: &str, byte_offset: u32, overlays: Option<&OverlayManager>) -> Option<String> {
        let (r_idx, fid, _) = self.activate(ws, Path::new(file), byte_offset, overlays)?;
        let engine = self.engine.as_ref()?;
        let (snap, new_tree, _) = engine.active_def_map(r_idx)?;
        let (tree, db) = (new_tree.unwrap_or(&snap.mod_tree), RidxV5ItemDb::view(ws, &engine.src, &engine.state));
        let module = tree.compiled_module_around(&db, engine.parsed.as_ref()?.tree(), fid, byte_offset)?;
        Some(tree.crate_path(module).to_string())
    }
}

/// The path at which `def` is declared: of an export of the standard library, that of the original.
fn declared_at(ws: &WorkspaceIndex, def: GlobalDefId) -> Option<&str> {
    let reader = ws.readers().get(def.krate.0 as usize)?;
    let def = reader.definitions().get(def.index as usize)?;
    Some(reader.get_str(if def.is_reexport() { def.sig_offset() } else { def.path_offset() }))
}

/// The module or type of the module around the byte `at` that `use name::…;` written there would start at. One that a glob
/// brings in is ambiguous beside a crate of its name (E0659).
pub(super) fn query_use_start(ws: &WorkspaceIndex, engine: &LiveEngine, r_idx: usize, (fid, canon): (FileId, &Path), at: u32, name: &str) -> Option<NameTarget> {
    let parsed = engine.parsed.as_ref()?;
    let (snap, mod_tree, dm) = engine.active_def_map(r_idx)?;
    let (st, name) = (parsed.tree(), norm_ident(name));
    let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state);
    let found = dm.scope(mod_tree.unwrap_or(&snap.mod_tree).compiled_module_around(&db, st, fid, at)?).get(name).types?;
    let wins = match found.origin {
        BindingOrigin::Explicit => true,
        BindingOrigin::Glob => !dm.extern_prelude.contains_key(name),
        _ => false,
    };
    wins.then(|| declared(&db, dm, canon, parsed, st, found.def, found.local)).flatten()
}

/// The items called `name` that the file `fid` declares in other modules than the one around the byte `at`, which can see
/// them: the path of each from the root of the crate, as the index would spell it, and its kind.
pub(super) fn query_items_beside(ws: &WorkspaceIndex, engine: &LiveEngine, r_idx: usize, fid: FileId, at: u32, name: &str) -> Option<Vec<(String, DefKind)>> {
    let parsed = engine.parsed.as_ref()?;
    let (snap, mod_tree, dm) = engine.active_def_map(r_idx)?;
    let (st, mod_tree, name) = (parsed.tree(), mod_tree.unwrap_or(&snap.mod_tree), norm_ident(name));
    let here = mod_tree.compiled_module_around(&RidxV5ItemDb::view(ws, &engine.src, &engine.state), st, fid, at)?;
    let of_file = mod_tree.modules_for_file(fid).next()?;
    let mut items = Vec::new();
    let mut modules = vec![(of_file, st.root(), mod_tree.crate_path(of_file).to_string())];
    while let Some((module, body, path)) = modules.pop() {
        for item in st.children(body) {
            let Some((kind, declared)) = kind_of_item(st.kind(item)).zip(st.child(item, SyntaxKind::Name).map(|n| norm_ident(st.text(n)))) else { continue };
            // By the text: a module read from the index has `pub(in a::b)` for `pub(crate)`.
            let (vis, within) = extract_visibility(st, item);
            if !is_descendant_or_eq(mod_tree, here, compute_vis_mod(mod_tree, module, vis, within).1) {
                continue;
            }
            // One that a `#[cfg]` leaves out is not in the scope.
            let compiled = dm.scope(module).get(declared);
            let is_compiled = [compiled.types, compiled.values].into_iter().flatten().any(|b| map_item_kind_to_def_kind(b.kind) == kind);
            if declared == name && module != here && is_compiled {
                items.push((raw_names::of_bare(&format!("{path}::{name}")), kind));
            }
            let inner = st.child(item, SyntaxKind::ItemList).filter(|_| kind == DefKind::Mod);
            modules.extend(inner.and_then(|inner| Some((mod_tree.find_child(module, declared)?, inner, format!("{path}::{declared}")))));
        }
    }
    Some(items)
}

/// What an item of a module is, when a `use` can bring it in by its path.
fn kind_of_item(kind: SyntaxKind) -> Option<DefKind> {
    Some(match kind {
        SyntaxKind::Module => DefKind::Mod,
        SyntaxKind::Struct => DefKind::Struct,
        SyntaxKind::Enum => DefKind::Enum,
        SyntaxKind::Union => DefKind::Union,
        SyntaxKind::Trait => DefKind::Trait,
        SyntaxKind::TypeAlias => DefKind::TyAlias,
        SyntaxKind::Fn => DefKind::Fn,
        SyntaxKind::Const => DefKind::Const,
        SyntaxKind::Static => DefKind::Static,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_taken_where_the_item_would_have_it() {
        let names = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<HashSet<_>>();
        let level = ModuleLevel { named: [names(&["Row", "config"]), names(&["Both", "load"]), names(&["config"])], ..Default::default() };
        // A function and a type can have one name; a struct has it for its constructor too.
        assert!(!level.has("Row", DefKind::Fn) && !level.has("Both", DefKind::Enum) && !level.has("load", DefKind::Mod));
        assert!(level.has("Row", DefKind::Struct) && level.has("Both", DefKind::Struct) && level.has("Both", DefKind::Const));
        assert!(level.has("config", DefKind::Macro) && level.has("config", DefKind::Mod) && !level.has("config", DefKind::Fn));
    }
}
