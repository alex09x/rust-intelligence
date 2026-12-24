/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The macros of a crate that code in it sees without a path or a `use`. A `macro_rules!` is seen by all that is written below it, in
//! the modules there too, and `#[macro_use]` hands those of a module to what is below the module. The index knows the macros and not
//! where they are seen: the texts of the modules around tell that.

use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use ridx_format::{join_resolving_overlap, DefKind, WorkspaceIndex};
use ridx_syntax::name_res::{eval_inner_attrs, eval_outer_attrs, CrateId, EffectiveAttrs, FileId, ItemDb, ModuleId};
use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree};

use super::parsed::CachedParsed;
use super::query_name::{place, NameTarget};
use super::query_scope::ScopeName;
use super::query_state::LiveEngine;
use super::v5_db::RidxV5ItemDb;

/// How deep modules can hand on the macros of modules in them.
const MAX_DEPTH: u8 = 16;

struct Walk<'a> {
    ws: &'a WorkspaceIndex,
    engine: &'a mut LiveEngine,
    unit: usize,
    is_wanted: &'a dyn Fn(&str) -> bool,
    found: Vec<ScopeName>,
}

/// A module on the way to the code: its number, its name and its file.
type Step = (ModuleId, String, FileId);

/// The macros that `is_wanted` of those that the byte `at` of `asked` sees, the text asked about in unit `unit`: the closest first.
pub(super) fn macros_by_place(ws: &WorkspaceIndex, engine: &mut LiveEngine, unit: usize, asked: &CachedParsed, at: u32, is_wanted: &dyn Fn(&str) -> bool) -> Vec<ScopeName> {
    let mut walk = Walk { ws, engine, unit, is_wanted, found: Vec::new() };
    let way = walk.way_to(asked, at).unwrap_or_default();
    for (n, (module, _, file)) in way.iter().enumerate() {
        let Some((text, items)) = walk.items_of(&way[..=n], *file) else { continue };
        let next = way.get(n + 1).map(|(_, name, _)| name.as_str());
        let is_end = |walk: &Walk<'_>, item: NodeId| match next {
            Some(name) => module_name(text.tree(), item) == Some(name) && walk.attrs(&text, item).enabled,
            None => text.tree().range(item).start >= at as usize,
        };
        walk.leave(&text, items, *module, &is_end, 0);
    }
    let known = way.iter().rev().take_while(|(_, _, file)| *file == asked.file).count();
    walk.leave_left_out(asked, at, known);
    walk.found.reverse();
    walk.found
}

/// The name of the module that `item` declares.
fn module_name<'s>(st: &SyntaxTree<'s>, item: NodeId) -> Option<&'s str> {
    let name = (st.kind(item) == K::Module).then(|| st.child(item, K::Name)).flatten()?;
    Some(norm_ident(st.text(name)))
}

impl<'a> Walk<'a> {
    fn db(&self) -> RidxV5ItemDb<'_> {
        RidxV5ItemDb::view(self.ws, &self.engine.src, &self.engine.state)
    }

    fn krate(&self) -> CrateId {
        CrateId(self.unit as u32)
    }

    fn attrs<'s>(&self, text: &'s CachedParsed, item: NodeId) -> EffectiveAttrs<'s> {
        let (st, db) = (text.tree(), self.db());
        let mut attrs = eval_outer_attrs(st, item, &db, self.krate());
        if let Some(body) = st.child(item, K::ItemList).filter(|_| st.kind(item) == K::Module) {
            eval_inner_attrs(st, body, &db, self.krate(), &mut attrs);
        }
        attrs
    }

    /// The modules from the root of the crate to the one around the byte `at` of `asked`, the last one that is compiled.
    fn way_to(&mut self, asked: &CachedParsed, at: u32) -> Option<Vec<Step>> {
        let (snapshot, new_tree, _) = self.engine.active_def_map(self.unit)?;
        let tree = new_tree.unwrap_or(&snapshot.mod_tree);
        let mut module = tree.module_around(&self.db().reading(asked), asked.tree(), asked.file, at)?;
        let mut modules = vec![(module, tree.name(module).to_string())];
        while module != ModuleId::ROOT {
            module = tree.module(module).parent;
            modules.push((module, tree.name(module).to_string()));
        }
        modules.into_iter().rev().map(|(module, name)| Some((module, name, self.file_of(module)?))).collect()
    }

    /// The file with the items of `module`.
    fn file_of(&mut self, module: ModuleId) -> Option<FileId> {
        let (snapshot, new_tree, map) = self.engine.active_def_map(self.unit)?;
        let known = new_tree.unwrap_or(&snapshot.mod_tree).module(module).file;
        if known.is_some() {
            return Some(known);
        }
        // The tree of a crate that is as indexed has the files of the modules that were asked about.
        if module == ModuleId::ROOT {
            return self.engine.ensure_root_file(self.ws, self.unit);
        }
        let (reader, shard) = (&self.ws.readers()[self.unit], &self.engine.state.shards[self.unit]);
        let written = shard
            .items_of_module(map.scope(module).index_def.index)
            .iter()
            .filter_map(|&item| reader.definitions().get(item as usize))
            .find(|item| !item.is_macro_expansion() && !item.is_reexport())?;
        let in_index = written.span().file_id();
        let known = shard.file_map.get(in_index as usize).copied().filter(|file| file.is_some());
        if known.is_some() {
            return known;
        }
        let folder = self.engine.state.metas[self.unit].source_root.as_deref().unwrap_or(&self.engine.src.ws_root);
        let path = join_resolving_overlap(folder, Path::new(reader.get_file(in_index)));
        self.engine.read_file_of(self.ws, self.unit, &path)
    }

    /// The text that `file` has now, when there can be macros in it.
    fn text_of(&mut self, file: FileId) -> Option<Arc<CachedParsed>> {
        let asked = self.engine.parsed.as_ref().filter(|asked| asked.file == file);
        let changed = asked.or_else(|| self.engine.state.changed_texts.get(&(self.krate(), file)).map(|text| &text.parsed)).cloned();
        let may_have_macros = |text: &str| text.contains("macro_rules") || text.contains("macro_use") || self.has_made_macros(file);
        match changed {
            Some(text) => Some(text).filter(|text| may_have_macros(&text.src)),
            None => may_have_macros(&self.engine.src.files[file.0 as usize].text).then(|| self.engine.indexed(file, None)),
        }
    }

    /// Whether calls of macros in `file` made macros.
    fn has_made_macros(&self, file: FileId) -> bool {
        let (reader, shard) = (&self.ws.readers()[self.unit], &self.engine.state.shards[self.unit]);
        let mut made = reader.macro_defs_iter().filter_map(|made| reader.definitions().get(made.def_index as usize)).filter(|made| made.is_macro_expansion());
        made.any(|made| shard.file_map.get(made.span().file_id() as usize) == Some(&file))
    }

    /// The text with the items of the last module of `way`, and the node they are in.
    fn items_of(&mut self, way: &[Step], file: FileId) -> Option<(Arc<CachedParsed>, NodeId)> {
        let text = self.text_of(file)?;
        let st = text.tree();
        let inline = way.iter().rposition(|(_, _, other)| *other != file).map_or(1, |before| before + 2);
        let inside = |items: NodeId, (_, name, _): &Step| {
            let mut declared = st.children(items).filter(|&item| module_name(st, item) == Some(name));
            declared.find_map(|item| st.child(item, K::ItemList).filter(|_| self.attrs(&text, item).enabled))
        };
        let items = way.get(inline..).unwrap_or_default().iter().try_fold(st.root(), inside)?;
        Some((text, items))
    }

    /// Adds the macros that the `items` of `module` leave behind up to the one that `is_end`.
    fn leave(&mut self, text: &Arc<CachedParsed>, items: NodeId, module: ModuleId, is_end: &dyn Fn(&Self, NodeId) -> bool, depth: u8) {
        let st = text.tree();
        for item in st.children(items).filter(|&item| matches!(st.kind(item), K::MacroRules | K::MacroCall | K::Module)) {
            if is_end(self, item) {
                return;
            }
            match st.kind(item) {
                K::MacroRules => self.add_rules(text, item),
                K::MacroCall => self.add_made_by(text, item, module),
                _ => self.leave_module(text, item, module, depth),
            }
        }
    }

    /// Adds the macros above the byte `at` in what is around it of `asked` and not compiled: a module for another platform, or all of a
    /// file that is not in the crate. The first `known` modules of the text are compiled.
    fn leave_left_out(&mut self, asked: &CachedParsed, at: u32, known: usize) {
        let (st, inner) = (asked.tree(), asked.tree().covering(at as usize));
        let is_of_module = |&node: &NodeId| st.kind(node) == K::SourceFile || (st.kind(node) == K::ItemList && st.parent(node).is_some_and(|around| st.kind(around) == K::Module));
        let bodies: Vec<NodeId> = std::iter::once(inner).chain(st.ancestors(inner)).filter(is_of_module).collect();
        for items in bodies.into_iter().rev().skip(known) {
            let above = st.children(items).take_while(|&item| st.range(item).start < at as usize);
            above.filter(|&item| st.kind(item) == K::MacroRules).for_each(|item| self.add_rules(asked, item));
        }
    }

    fn leave_module(&mut self, text: &Arc<CachedParsed>, item: NodeId, around: ModuleId, depth: u8) {
        let (st, attrs) = (text.tree(), self.attrs(text, item));
        let Some(name) = module_name(st, item).filter(|_| attrs.enabled && depth < MAX_DEPTH) else { return };
        let body = st.child(item, K::ItemList);
        let Some((module, has_macros)) = self.module_in(around, name).filter(|&(_, has_macros)| attrs.macro_use || (has_macros && body.is_none())) else { return };
        let (text, items) = match body {
            Some(body) => (Arc::clone(text), body),
            None => {
                let Some(text) = self.file_of(module).and_then(|file| self.text_of(file)) else { return };
                let mut inside = EffectiveAttrs::default();
                eval_inner_attrs(text.tree(), text.tree().root(), &self.db(), self.krate(), &mut inside);
                if !(inside.enabled && (attrs.macro_use || inside.macro_use)) {
                    return;
                }
                let items = text.tree().root();
                (text, items)
            }
        };
        debug_assert!(has_macros || attrs.macro_use);
        self.leave(&text, items, module, &|_, _| false, depth + 1);
    }

    /// The module `name` in `around`, and whether there can be macros in it or in a module below it.
    fn module_in(&self, around: ModuleId, name: &str) -> Option<(ModuleId, bool)> {
        let (snapshot, new_tree, map) = self.engine.active_def_map(self.unit)?;
        let tree = new_tree.unwrap_or(&snapshot.mod_tree);
        let found = tree.find_child(around, name)?;
        let (definitions, shard) = (self.ws.readers()[self.unit].definitions(), &self.engine.state.shards[self.unit]);
        let is_macro = |item: &u32| definitions.get(*item as usize).is_some_and(|item| DefKind::from(item.kind) == DefKind::Macro);
        let (mut has_macros, mut modules) = (!snapshot.is_indexed_only(), vec![found]);
        while let Some(module) = modules.pop().filter(|_| !has_macros) {
            has_macros = shard.items_of_module(map.scope(module).index_def.index).iter().any(is_macro);
            modules.extend(tree.children(module).iter().map(|edge| edge.child));
        }
        Some((found, has_macros))
    }

    fn add_rules(&mut self, text: &CachedParsed, item: NodeId) {
        let st = text.tree();
        let Some(name) = st.child(item, K::Name).filter(|&name| (self.is_wanted)(norm_ident(st.text(name))) && self.attrs(text, item).enabled) else { return };
        let bytes = st.range(name);
        let bytes = (bytes.start as u32, bytes.end as u32);
        let def = self.db().reading(text).def_at_byte_span(self.krate(), text.file, bytes.0, bytes.1);
        let is_new = !def.is_some();
        let place = (is_new || !text.is_indexed()).then(|| place(&self.engine.src.path_of(text.file), &text.src, &text.lines, bytes, true));
        self.found.push(ScopeName {
            name: norm_ident(st.text(name)).to_string(),
            kind: DefKind::Macro,
            target: NameTarget { indexed: (!is_new).then_some((def.krate.0 as usize, def.index)), place },
            is_from_glob: false,
        });
    }

    /// Adds the macros of `module` that the index has inside of the call `item`.
    fn add_made_by(&mut self, text: &CachedParsed, item: NodeId, module: ModuleId) {
        let Some(call) = self.when_indexed(text, item) else { return };
        let Some((_, _, map)) = self.engine.active_def_map(self.unit) else { return };
        let (reader, shard, indexed) = (&self.ws.readers()[self.unit], &self.engine.state.shards[self.unit], &self.engine.src.files[text.file.0 as usize]);
        for &number in shard.items_of_module(map.scope(module).index_def.index) {
            let Some(made) = reader.definitions().get(number as usize).filter(|made| DefKind::from(made.kind) == DefKind::Macro) else { continue };
            let (name, span) = (norm_ident(reader.get_str(made.name_offset())), made.span());
            let is_here = shard.file_map.get(span.file_id() as usize) == Some(&text.file);
            let at = indexed.lines.to_byte(&indexed.text, span.start_line(), span.start_col()).filter(|_| is_here);
            if at.is_some_and(|at| call.contains(&at)) && (self.is_wanted)(name) {
                let target = NameTarget { indexed: Some((self.unit, number)), place: None };
                self.found.push(ScopeName { name: name.to_string(), kind: DefKind::Macro, target, is_from_glob: false });
            }
        }
    }

    /// The bytes that the call `item` had in the text that was indexed.
    fn when_indexed(&self, text: &CachedParsed, item: NodeId) -> Option<Range<u32>> {
        let st = text.tree();
        let (path, call) = (st.range(st.child(item, K::Path)?), st.range(item));
        let (path_start, path_end) = (path.start as u32, path.end as u32);
        let db = self.db().reading(text);
        let there = db.kept_of(self.krate(), text.file).map_or_else(|| db.place_when_read(text.file, path_start, path_end), |kept| kept.of(path_start, path_end))?;
        Some(there.0..there.0 + (call.end - path.start) as u32)
    }
}
