/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Files that no `mod` leads to, as one that is being written: each gets the module that it would be with a `mod` line in the module of
//! its folder.

use super::attr::{eval_inner_attrs, eval_inner_attrs_past_cfg, EffectiveAttrs};
use super::db::{FileId, ModuleId, VisKind};
use super::mod_builder::Builder;
use super::mod_macro_scope::MacroEnv;
use super::mod_tree::{parent_dir_str, MOD_FLAG_NON_MOD_RS, MOD_FLAG_NO_IMPLICIT_PRELUDE};
use crate::parser::parse;
use crate::sema_fn::norm_ident;
use crate::tree::SyntaxTree;

impl Builder<'_, '_> {
    /// The inner attributes of `file`, a module or the root. `None` when they leave it out, unless it is asked about.
    pub(super) fn attrs_of_file<'t>(&self, file: FileId, st: &SyntaxTree<'t>) -> Option<EffectiveAttrs<'t>> {
        let mut inner = EffectiveAttrs::default();
        eval_inner_attrs(st, st.root(), self.db, self.krate, &mut inner);
        let is_asked = || self.sources.asked_files().contains(&file);
        if inner.enabled {
            return Some(inner);
        }
        is_asked().then(|| eval_inner_attrs_past_cfg(st, st.root(), self.db, self.krate))
    }

    pub(super) fn attach_strays(&mut self) {
        let sources = self.sources;
        // The module that another one of them is in goes before it.
        let mut strays = sources.strays().to_vec();
        strays.sort_by_key(|&file| sources.file_path(file).trim_end_matches("/mod.rs").matches('/').count());
        for file in strays {
            if self.tree.file_to_modules.iter().any(|&(known, _)| known == file) {
                continue;
            }
            // `a/b.rs` and `a/b/mod.rs` are the module `b` of the folder `a`.
            let path = sources.file_path(file).strip_suffix(".rs").unwrap_or_default();
            let place = path.strip_suffix("/mod").unwrap_or(path);
            let folder = parent_dir_str(place);
            let name = norm_ident(place[folder.len()..].trim_start_matches('/'));
            let is_at_folder = |module: &ModuleId| {
                let known = &self.tree.modules[module.0 as usize];
                &self.tree.strings[known.dir_start as usize..known.dir_end as usize] == folder
            };
            let parent = (0..self.tree.modules.len() as u32).map(ModuleId).find(is_at_folder).unwrap_or(ModuleId::ROOT);
            if name.is_empty() {
                continue;
            }
            // It is no other module of its name, such as one that is written inline.
            let is_taken = |name: &str| self.raw_edges.iter().any(|(known, edge)| *known == parent && self.tree.child_name(edge) == name);
            let mut own_name = name.to_string();
            for number in 2.. {
                if !is_taken(&own_name) {
                    break;
                }
                own_name = format!("{name}_{number}");
            }
            let own;
            let st: &SyntaxTree<'_> = match self.borrow_cached.as_deref_mut().and_then(|known| known(file)) {
                Some(known) => known,
                None => {
                    own = parse(sources.file_text(file));
                    &own
                }
            };
            let Some(inner) = self.attrs_of_file(file, st) else { continue };
            let of_parent = self.tree.modules[parent.0 as usize];
            let mut flags = of_parent.flags & MOD_FLAG_NO_IMPLICIT_PRELUDE;
            if inner.no_implicit_prelude {
                flags |= MOD_FLAG_NO_IMPLICIT_PRELUDE;
            }
            if place.len() == path.len() {
                flags |= MOD_FLAG_NON_MOD_RS;
            }
            self.scratch_dir.clear();
            self.scratch_dir.push_str(place);
            let module = self.alloc_module(parent, file, of_parent.file, u32::MAX, 0, 0, &own_name, VisKind::Private, flags);
            self.in_flight_files.push(file);
            self.scan_container(module, file, st, st.root(), &mut MacroEnv::new(), 0);
            self.in_flight_files.pop();
        }
    }
}
