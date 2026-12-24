/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the index has of a module, for the items that its text does not show: what a macro made of a call, for one. In a file with
//! other items than the indexed ones, the index answers for those that were kept.

use super::db::{FileId, GlobalDefId, ItemKind, ModuleId, VisKind};
use super::def_collect::Collector;
use super::per_ns::{compute_vis_mod, LocalItemId};
use crate::syntax_kind::SyntaxKind as K;
use crate::tree::{NodeId, SyntaxTree};

/// Where the item `node` starts behind its attributes. An edited item can have the same ones.
pub(crate) fn start_behind_attributes(st: &SyntaxTree<'_>, node: NodeId) -> u32 {
    let attributes = st.children(node).take_while(|&part| st.kind(part) == K::Attr);
    let first = attributes.last().map_or(st.node(node).first, |attribute| st.node(attribute).end);
    let token = st.tokens[first as usize..].iter().find(|token| !token.is_trivia());
    token.map_or(st.range(node).start as u32, |token| token.start)
}

impl Collector<'_> {
    /// Whether what the item `node` of `file` has inside is read from its text: the members of an `impl` or a trait, the type of an
    /// alias. The index knows them otherwise.
    pub(super) fn reads_inside(&self, file: FileId, st: &SyntaxTree<'_>, node: NodeId) -> bool {
        self.scan_all_impls || (self.dirty_files.contains(&file) && !self.is_kept(file, st, node))
    }

    /// Whether the item `node` was indexed as it is. What a macro made is when its call was.
    pub(super) fn is_kept(&self, file: FileId, st: &SyntaxTree<'_>, node: NodeId) -> bool {
        self.call.unwrap_or_else(|| {
            let start = start_behind_attributes(st, node);
            self.db.is_kept(self.krate, file, start, start + 1)
        })
    }

    /// Adds the items of the module that its text has not shown, those from the number `item_mark` on.
    pub(super) fn supplement_indexed_defs(&mut self, mod_id: ModuleId, file: FileId, item_mark: usize) {
        if self.scratch_idx_defs.is_empty() {
            return;
        }
        let extras: Vec<(GlobalDefId, String, ItemKind, VisKind, bool)> = self
            .scratch_idx_defs
            .iter()
            .filter(|d| !matches!(d.kind, ItemKind::Mod | ItemKind::Use | ItemKind::Impl | ItemKind::Field))
            .filter(|d| !self.dirty_files.contains(&self.db.def_file(d.id)) || self.db.is_def_kept(d.id))
            .filter(|d| {
                !self.out.items[item_mark..].iter().any(|it| {
                    it.module == mod_id
                        && it.parent_enum == LocalItemId::NONE
                        && &self.out.strings[it.name_start as usize..it.name_end as usize] == d.name
                        && it.kind.ns_mask(it.has_value_ctor).0 & d.kind.ns_mask(d.has_value_ctor).0 != 0
                })
            })
            .map(|d| (d.id, d.name.to_string(), d.kind, d.vis, d.has_value_ctor))
            .collect();
        for (id, name, kind, vis, has_ctor) in extras {
            let (_, vis_mod) = compute_vis_mod(self.mod_tree, mod_id, vis, None);
            self.push_item(mod_id, file, LocalItemId::NONE, id, &name, kind, vis, vis_mod, has_ctor, false, 0, 0);
        }
    }
}
