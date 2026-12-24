/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a path to a module can go on with: the items that the module declares, and those that its `use`s bring in, as far as the code
//! with the path sees them.

use super::manifest::WorkspaceSymbol;
use super::root_items::is_item_of_module;
use super::WorkspaceIndex;
use crate::format::{DefEntry, DefKind, ItemVis, UseOwner};
use crate::item_path;
use crate::reader::{IndexReader, ResolvedDefinition};
use crate::ty_arena::UseView;
use std::cell::RefCell;
use std::path::PathBuf;

/// The code of a file that has a path to a module.
pub struct PathIn<'a> {
    ws: &'a WorkspaceIndex,
    file: &'a str,
    krate: Option<&'a str>,
    /// The module around the code with its crate, or else those that the file is; none of a file that the index does not have.
    modules: Vec<String>,
    is_module_known: bool,
    /// The path goes to a module around the code, as `super::` does: nothing is hidden there.
    is_from_around: bool,
    /// The last file that was read for its items, with its text.
    read: RefCell<(PathBuf, String)>,
}

impl<'a> PathIn<'a> {
    /// `module` is the path of the module around the code from the root of its crate, `crate::user::tests`, when that is known.
    pub fn new(ws: &'a WorkspaceIndex, file: &'a str, module: Option<&str>, is_from_around: bool) -> Self {
        let krate = ws.crate_name_for_file(file);
        let around = krate.zip(module.and_then(|module| module.strip_prefix("crate"))).map(|(krate, rest)| format!("{krate}{rest}"));
        let is_module_known = around.is_some();
        let modules = around.map_or_else(|| ws.module_paths_of_file(file).into_iter().map(|(module, _)| module).collect(), |module| vec![module]);
        Self { ws, file, krate, modules, is_module_known, is_from_around, read: RefCell::default() }
    }

    /// Whether the code sees what has the visibility `vis` in the module at `module`, a path with the crate of reader `idx`: `written`, an
    /// item or a `use`, or one of the names of a glob.
    fn sees(&self, idx: usize, module: &str, vis: ItemVis, written: Option<&DefEntry>) -> bool {
        let is_inside = |module: &str| self.modules.iter().any(|here| here.strip_prefix(module).is_some_and(|rest| rest.is_empty() || rest.starts_with("::")));
        let is_around = |module: &str| self.is_from_around || self.modules.is_empty() || is_inside(module);
        match vis {
            ItemVis::Public => true,
            _ if self.krate != Some(self.ws.readers[idx].crate_name()) => false,
            ItemVis::Crate => true,
            // `pub(super)`, or `pub(in path)`, of which only the text tells the path: it is taken for one around the code.
            ItemVis::Restricted => is_around(module.rsplit_once("::").map_or(module, |(above, _)| above)) || written.is_some_and(|def| self.is_pub_in(idx, def)),
            ItemVis::Private => {
                let is_in_this_file = || written.is_some_and(|def| self.ws.reader_find_file_id(idx, self.file) == Some(def.span().file_id()));
                is_around(module) || (!self.is_module_known && is_in_this_file())
            }
        }
    }

    fn is_pub_in(&self, idx: usize, def: &DefEntry) -> bool {
        let def = self.ws.make_resolved_definition(idx, def);
        let (file, mut read) = (def.resolved_path(), self.read.borrow_mut());
        if read.0 != *file {
            *read = (file.to_path_buf(), std::fs::read_to_string(&file).unwrap_or_default());
        }
        read.1.lines().nth((def.start_line as usize).saturating_sub(1)).is_some_and(|line| line.contains("pub(in "))
    }

    /// Whether the path goes on from the module of `def` to it.
    pub fn leads_to(&self, def: &ResolvedDefinition<'_>) -> bool {
        let Some(idx) = def.reader_idx.filter(|_| is_item_of_module(def.kind) || def.kind == DefKind::Use) else { return true };
        let reader = &self.ws.readers[idx];
        let is_it = |found: &DefEntry| DefKind::from(found.kind) == def.kind && found.is_reexport() == def.is_reexport && found.span().start_line() == def.start_line;
        let Some((number, entry)) = reader.definitions_at_path(def.path).find(|(_, found)| is_it(found)) else { return true };
        let path = item_path::full(def.path, reader.crate_name());
        let Some((module, _)) = path.rsplit_once("::") else { return true };
        match reader.macro_def_for_def(number) {
            // It is seen by what stands below it, and with `#[macro_export]` it has a path at the root of its crate. A `use` that names it
            // is an item of its own.
            Some(made) if made.is_macro_rules() && !def.is_reexport => made.is_exported() && module == reader.crate_name(),
            _ => self.sees(idx, module, entry.item_vis(), Some(entry)),
        }
    }

    /// What the `use`s of the module at `path`, which starts with its crate, bring in, under the names it has there.
    pub fn items_used_in(&self, path: &str) -> Vec<(&'a str, ResolvedDefinition<'a>)> {
        let krate = path.split("::").next().unwrap_or(path);
        let is_module = |(_, def): &(u32, &DefEntry)| DefKind::from(def.kind) == DefKind::Mod && !def.is_reexport();
        let mut items = Vec::new();
        for idx in self.ws.candidate_reader_indices_for_file(self.file).into_iter().filter(|&idx| self.ws.readers[idx].crate_name() == krate) {
            let reader = &self.ws.readers[idx];
            let Some(module) = reader.definitions_at_path(&reader.recorded(path)).find(is_module).map(|(number, _)| UseOwner::Def(number)) else { continue };
            let written = |import: &UseView<'_>| reader.definitions().get(import.def_index? as usize);
            items.extend(self.ws.items_named_by_uses(idx, module, |import| self.sees(idx, path, import.vis, written(import))));
        }
        items
    }
}

impl WorkspaceIndex {
    /// Whether the module that declares the macro `s` has a `use` of its name for more of the crate, as `pub(crate) use name;`.
    pub fn is_macro_shown_by_a_use(&self, s: &WorkspaceSymbol<'_>) -> bool {
        let name = s.name.strip_prefix("r#").unwrap_or(s.name);
        let shown_by = |&idx: &usize| {
            let reader = &self.readers[idx];
            let number = macro_at(reader, s.path, s.span.start_line())?;
            let owner = match item_path::to_root(s.path, reader.crate_name()).rsplit_once("::") {
                None => UseOwner::CrateRoot,
                Some((module, _)) => UseOwner::Def(reader.definition_index_by_path(&reader.from_root(module))?),
            };
            let brings_in = |import: &UseView<'_>| import.macro_def.and_then(|target| reader.ty_arena().def(target)?.local_def_idx);
            reader.uses_for_owner(owner).find(|import| import.name == name && import.vis != ItemVis::Private && brings_in(import) == Some(number))
        };
        self.readers_for_crate_fast(s.crate_name).iter().find_map(shown_by).is_some()
    }
}

/// The number of the macro that `reader` has at `path`, declared from the 1-based `line` on.
fn macro_at<B: AsRef<[u8]>>(reader: &IndexReader<B>, path: &str, line: u32) -> Option<u32> {
    let is_it = |found: &DefEntry| DefKind::from(found.kind) == DefKind::Macro && !found.is_reexport() && found.span().start_line() == line;
    reader.definitions_at_path(path).find(|(_, found)| is_it(found)).map(|(number, _)| number)
}
