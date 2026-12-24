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
use ridx_syntax::name_res::{BindingOrigin, CrateDefMap, Edition, FileId, GlobalDefId, ItemDb, ModuleId, ModuleTree, PerNs};
use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree};

use super::macros_by_place::macros_by_place;
use super::query_loc::map_item_kind_to_def_kind;
use super::query_name::{declared, NameTarget};
use super::query_state::LiveEngine;
use super::v5_db::{RidxV5ItemDb, PROC_MACRO_SYNTH_BIT};

/// The numbers of the namespaces of types and of macros, with that of values between them.
const TYPES: usize = 0;
const MACROS: usize = 2;

/// Crates that come with the compiler and that code can name only once the root of its crate declares them.
const DECLARED_FIRST: [&str; 3] = ["alloc", "proc_macro", "test"];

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

/// Where a name is typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameAt {
    Code,
    /// The first name of a path in a `use`: a macro can stand there, and else what the path can go on from.
    StartOfUse,
    /// The name after the `::` that a path starts with, that of a crate.
    AfterColons,
}

#[derive(Default)]
struct Names {
    found: Vec<ScopeName>,
    taken: HashSet<(String, usize)>,
}

impl Names {
    fn is_new(&mut self, name: &str, namespace: usize) -> bool {
        self.taken.insert((name.to_string(), namespace))
    }

    fn add(&mut self, more: Vec<ScopeName>, namespace: usize) {
        for name in more {
            if self.is_new(&name.name, namespace) {
                self.found.push(name);
            }
        }
    }
}

/// The names that `is_wanted` of those seen at the byte `at` of the file asked about, the closest first: of the blocks and the
/// module around it, macros by their place, and crates. A name that a `use` brings in for a type and for a function is there
/// twice. The prelude's names are not among them.
pub(super) fn query_names_in_scope(
    ws: &WorkspaceIndex,
    engine: &mut LiveEngine,
    r_idx: usize,
    (fid, canon): (FileId, &Path),
    (at, place): (u32, NameAt),
    is_wanted: &dyn Fn(&str) -> bool,
) -> Option<Vec<ScopeName>> {
    let parsed = &*engine.parsed.clone()?;
    let by_place = if place == NameAt::AfterColons { Vec::new() } else { macros_by_place(ws, engine, r_idx, parsed, at, is_wanted) };
    let (snap, new_tree, dm) = engine.active_def_map(r_idx)?;
    let (st, db) = (parsed.tree(), RidxV5ItemDb::view(ws, &engine.src, &engine.state).reading(parsed));
    let tree = new_tree.unwrap_or(&snap.mod_tree);
    // Code that is not compiled has the crates, and what is in its own text.
    let around = tree.compiled_module_around(&db, st, fid, at);
    let of_module = |module: ModuleId| dm.scope(module).entries.iter().map(|(name, &found)| (name.as_str().to_string(), found)).collect();
    // The paths of a `use` start at the root in edition 2015, and all that start with `::`.
    let mut scopes = match place {
        NameAt::StartOfUse | NameAt::AfterColons if dm.edition == Edition::Edition2015 => vec![of_module(ModuleId::ROOT)],
        NameAt::AfterColons => vec![Vec::new()],
        _ => {
            let mut scopes = snap.names_of_blocks_around(&db, new_tree, dm, fid, st, at);
            scopes.push(around.map_or_else(Vec::new, of_module));
            scopes
        }
    };
    let module = scopes.pop()?;
    let mut names = Names::default();
    let add_scope = |names: &mut Names, mut scope: Vec<(String, PerNs)>, is_block: bool| {
        scope.retain(|(name, _)| name != "_" && is_wanted(name));
        scope.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        for (name, found) in scope {
            for (namespace, binding) in [found.types, found.values, found.macros].into_iter().enumerate() {
                let Some(binding) = binding.filter(|b| matches!(b.origin, BindingOrigin::Glob | BindingOrigin::Explicit)) else { continue };
                let kind = map_item_kind_to_def_kind(binding.kind);
                if place != NameAt::Code && !matches!(kind, DefKind::Mod | DefKind::Enum) {
                    continue;
                }
                if is_block && namespace == MACROS && is_declared_below(st, at as usize, &name) {
                    continue;
                }
                // Of two items that globs bring in by one name neither can be named.
                if !names.is_new(&name, namespace) || kind == DefKind::Other || binding.ambiguous {
                    continue;
                }
                // The index has no number for a module that is new.
                let def = if binding.def.is_some() || !binding.local_mod.is_some() { binding.def } else { GlobalDefId::of_new_module(binding.local_mod) };
                let Some(target) = declared(&db, dm, canon, parsed, st, def, binding.local) else { continue };
                // A struct and its constructor are one item.
                if !names.found.iter().rev().take_while(|known| known.name == name).any(|known| known.target == target) {
                    names.found.push(ScopeName { name: name.clone(), kind, target, is_from_glob: binding.origin == BindingOrigin::Glob });
                }
            }
        }
    };
    for block in scopes {
        add_scope(&mut names, block, true);
    }
    names.add(by_place, MACROS);
    add_scope(&mut names, module, false);
    names.add(crates(&db, dm, tree, place, is_wanted), TYPES);
    if place != NameAt::AfterColons {
        names.add(macros_of_crates(&db, dm, is_wanted), MACROS);
    }
    Some(names.found)
}

/// The macros that `#[macro_use] extern crate`s bring in. Those of the standard library are the prelude's.
fn macros_of_crates(db: &RidxV5ItemDb<'_>, dm: &CrateDefMap, is_wanted: &dyn Fn(&str) -> bool) -> Vec<ScopeName> {
    let declared_by = |def: GlobalDefId| db.function_making(def).unwrap_or(def);
    let brought_in = dm.prelude.iter().filter_map(|(name, found)| Some((name.as_str(), declared_by(db.canonical_def(found.macros?.def)))));
    let is_of_std = |def: GlobalDefId| db.metas.get(def.krate.0 as usize).is_none_or(|krate| krate.is_sysroot);
    let is_numbered = |def: GlobalDefId| def.index & PROC_MACRO_SYNTH_BIT == 0;
    let mut macros: Vec<ScopeName> = brought_in
        .filter(|&(name, def)| is_wanted(name) && !is_of_std(def) && is_numbered(def))
        .map(|(name, def)| {
            let target = NameTarget { indexed: Some((def.krate.0 as usize, def.index)), place: None };
            ScopeName { name: name.to_string(), kind: DefKind::Macro, target, is_from_glob: true }
        })
        .collect();
    macros.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    macros
}

/// The crates that code can name without a declaration of its own in the module: those that Cargo hands to its crate, the standard
/// library, and those that the root declares.
fn crates(db: &RidxV5ItemDb<'_>, dm: &CrateDefMap, tree: &ModuleTree, place: NameAt, is_wanted: &dyn Fn(&str) -> bool) -> Vec<ScopeName> {
    let mut handed = Vec::new();
    db.extern_crates(dm.krate, &mut handed);
    let is_from_root = dm.edition == Edition::Edition2015 && place != NameAt::Code;
    let is_named = |name: &str, root: GlobalDefId| {
        let is_declared = dm.scope(ModuleId::ROOT).entries.get(name).and_then(|found| found.types).is_some_and(|found| found.def == root);
        match name {
            // The map that is made from the index alone does not know `#![no_std]`; its root has the `extern crate std` of the compiler.
            "std" => is_declared || !(dm.indexed_clean || tree.no_std),
            "core" => !tree.no_core && (is_declared || !is_from_root),
            _ if is_declared => true,
            _ if DECLARED_FIRST.contains(&name) => handed.iter().any(|(krate, _)| *krate == name),
            _ => !is_from_root,
        }
    };
    let named = dm.extern_prelude.iter().map(|(name, &(_, root))| (name.as_str(), root)).filter(|&(name, root)| is_wanted(name) && is_named(name, root));
    let krate = |name: &str, root: Option<GlobalDefId>| ScopeName {
        name: name.to_string(),
        kind: DefKind::Mod,
        target: NameTarget { indexed: root.map(|root| (root.krate.0 as usize, root.index)), place: None },
        is_from_glob: false,
    };
    let mut crates: Vec<ScopeName> = named.map(|(name, root)| krate(name, Some(root))).collect();
    crates.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    // `proc_macro`, which is not indexed.
    let by_name = db.metas.get(dm.krate.0 as usize).into_iter().flat_map(|krate| &krate.named_crates);
    crates.extend(by_name.filter(|name| !is_from_root && is_wanted(name)).map(|name| krate(name, None)));
    crates
}

/// Whether the blocks around the byte `at` declare a macro `name`, and only below that byte: it is not seen there.
fn is_declared_below(st: &SyntaxTree<'_>, at: usize, name: &str) -> bool {
    let inner = st.covering(at);
    let blocks = std::iter::once(inner).chain(st.ancestors(inner)).filter(|&node| st.kind(node) == K::BlockExpr);
    let is_named = |&item: &NodeId| st.kind(item) == K::MacroRules && st.child(item, K::Name).is_some_and(|known| norm_ident(st.text(known)) == name);
    let mut declared = blocks.flat_map(|block| st.children(block)).filter(is_named).map(|item| st.range(item).start).peekable();
    declared.peek().is_some() && declared.all(|start| start >= at)
}
