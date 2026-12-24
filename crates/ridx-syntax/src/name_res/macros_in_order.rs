/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which macros each module of a crate sees without a path. A `macro_rules!` is seen by what the text has below it, in the modules
//! declared there too, and a `#[macro_use]` module leaves its own to what is below the module.

use super::db::{FileId, GlobalDefId, ModuleId};
use super::def_collect::CollectedCrate;
use super::mod_tree::{ModuleTree, MOD_FLAG_MACRO_USE};
use super::per_ns::LocalItemId;

/// What decides that in the text of a module, in the order of the text. What a call of a macro makes stands where the call does.
#[derive(Clone, Copy, Debug)]
pub(super) enum Declared {
    Macro(LocalItemId),
    Module(ModuleId),
}

struct Walk<'a> {
    tree: &'a ModuleTree,
    /// What each module declares.
    in_order: Vec<Vec<Declared>>,
    collected: &'a CollectedCrate,
    seen: Vec<Vec<(LocalItemId, GlobalDefId)>>,
}

impl CollectedCrate {
    /// What the modules declare whose text is in none of `files`.
    pub(super) fn declared_outside_of(&self, files: &[FileId], tree: &ModuleTree) -> Vec<(ModuleId, Declared)> {
        self.declared.iter().copied().filter(|&(module, _)| !files.contains(&tree.module(module).file)).collect()
    }

    /// Finds the macros of each module: those from around it first, and of two with one name the one that hides the other last.
    pub(super) fn find_macros_in_order(&mut self, tree: &ModuleTree) {
        let mut in_order = vec![Vec::new(); tree.modules.len()];
        for &(module, declared) in &self.declared {
            in_order[module.0 as usize].push(declared);
        }
        if in_order.is_empty() {
            return;
        }
        let seen = vec![Vec::new(); in_order.len()];
        let mut walk = Walk { tree, in_order, collected: self, seen };
        walk.enter(ModuleId::ROOT, &mut Vec::new());
        self.textual_macros = walk.seen;
    }
}

impl Walk<'_> {
    /// Walks through `module`, whose first line sees the macros `above`, and leaves there what its last line sees.
    fn enter(&mut self, module: ModuleId, above: &mut Vec<(LocalItemId, GlobalDefId)>) {
        let tree = self.tree;
        let mut declared = std::mem::take(&mut self.in_order[module.0 as usize]);
        // A module that a macro made without telling its place is taken for one at the end.
        let is_known = |child: ModuleId| declared.iter().any(|declared| matches!(declared, Declared::Module(known) if *known == child));
        let unknown: Vec<Declared> = tree.children(module).iter().filter(|edge| !is_known(edge.child)).map(|edge| Declared::Module(edge.child)).collect();
        declared.extend(unknown);
        for next in declared {
            match next {
                Declared::Macro(item) => above.push((item, self.collected.items[item.0 as usize].index_def)),
                Declared::Module(child) => {
                    let before = above.len();
                    self.enter(child, above);
                    if tree.module(child).flags & MOD_FLAG_MACRO_USE == 0 {
                        above.truncate(before);
                    }
                }
            }
        }
        self.seen[module.0 as usize].clone_from(above);
    }
}
