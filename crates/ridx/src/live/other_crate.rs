/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a path stands for in another crate, by the text that crate has now. The map of a crate has the names of the others as they were indexed.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

use ridx_format::{canonicalize_cached, WorkspaceIndex};
use ridx_syntax::name_res::{CrateId, ItemDb};

use super::query::{LiveDb, LiveTy};
use super::query_name::NameTarget;
use super::query_state::LiveEngine;
use super::v5_db::RidxV5ItemDb;
use crate::overlay::OverlayManager;

impl LiveDb {
    /// Those of `files` that are in crates which the one with `file` uses, by the names that it has for them: `Cargo.toml` can give a crate another one.
    pub fn used_by(&mut self, ws: &WorkspaceIndex, file: &str, files: &[&String], overlays: Option<&OverlayManager>) -> BTreeMap<String, Vec<String>> {
        self.sync_engine(ws);
        let (mut found, manual) = (BTreeMap::new(), &self.manual_overlays);
        let Some(engine) = self.engine.as_mut() else { return found };
        let unit_of = |engine: &mut LiveEngine, file: &str| engine.locate_and_parse_file(ws, Path::new(file), manual, overlays).map(|(unit, ..)| unit);
        let Some(own) = unit_of(engine, file) else { return found };
        let mut others: Vec<(usize, &String)> = files.iter().filter_map(|file| Some((unit_of(engine, file)?, *file))).collect();
        others.retain(|&(unit, _)| !engine.is_same_crate(ws, own, unit));
        if others.is_empty() {
            return found;
        }
        // Its tests can use more.
        let mut used: BTreeSet<(String, usize)> = BTreeSet::new();
        for unit in 0..engine.state.metas.len() {
            if engine.is_same_crate(ws, own, unit) {
                let mut names = Vec::new();
                engine.state.ensure_meta(ws, unit);
                let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state);
                db.extern_crates(CrateId(unit as u32), &mut names);
                used.extend(names.into_iter().map(|(name, krate)| (name.to_string(), krate.0 as usize)));
            }
        }
        for (name, krate) in used {
            let of_crate: Vec<String> = others.iter().filter(|(unit, _)| engine.is_same_crate(ws, krate, *unit)).map(|(_, file)| file.to_string()).collect();
            if !of_crate.is_empty() {
                found.insert(name, of_crate);
            }
        }
        found
    }

    /// The type of the expression that takes the bytes `expr` of `file`, with where the types in it are declared.
    pub fn type_with_places(&mut self, ws: &WorkspaceIndex, file: &str, expr: Range<usize>, overlays: Option<&OverlayManager>) -> Option<LiveTy> {
        let expr = expr.start as u32..expr.end as u32;
        let (unit, id, canon) = self.activate(ws, Path::new(file), expr.start, overlays)?;
        let engine = self.engine.as_mut()?;
        let items = engine.dirty_crates.get(&unit).map_or(0, |krate| krate.number);
        engine.type_of_expr(ws, unit, (id, &canon), items, &expr)
    }

    /// The path of the module that `file` is, with the name of its crate in front.
    pub fn module_of(&mut self, ws: &WorkspaceIndex, file: &str, overlays: Option<&OverlayManager>) -> Option<String> {
        if ws.source_hash_for_file(file).is_none() && self.is_root_of_target(ws, file, overlays) {
            // `tests/api.rs`, or `tests/api/main.rs`.
            let file = Path::new(file);
            let named = if file.ends_with("main.rs") { file.parent()?.file_name()? } else { file.file_stem()? };
            return Some(named.to_str()?.replace('-', "_"));
        }
        let (unit, file, _) = self.activate(ws, Path::new(file), 0, overlays)?;
        let engine = self.engine.as_mut()?;
        engine.state.ensure_meta(ws, unit);
        let krate = engine.state.metas[unit].crate_name.clone();
        let (snapshot, tree, _) = engine.active_def_map(unit)?;
        let tree = tree.unwrap_or(&snapshot.mod_tree);
        // It starts with `crate`.
        let path = tree.modules_for_file(file).next().map_or("", |module| tree.crate_path(module));
        Some(path.split_once("::").map_or_else(|| krate.clone(), |(_, below)| format!("{krate}::{below}")))
    }

    /// What `path`, the names behind `crate::`, stands for in the crate that `file` is in.
    pub fn target_of_path(&mut self, ws: &WorkspaceIndex, file: &str, path: &str, overlays: Option<&OverlayManager>) -> Option<NameTarget> {
        self.sync_engine(ws);
        let engine = self.engine.as_mut()?;
        let (unit, ..) = engine.locate_and_parse_file(ws, Path::new(file), &self.manual_overlays, overlays)?;
        engine.state.ensure_meta(ws, unit);
        let root = engine.state.metas[unit].root_rs_abs.clone()?;
        let end = engine.text_now(&canonicalize_cached(&root), (&self.manual_overlays, overlays))?.len() as u32;
        // A `use` cannot name the function of a type, and code no module.
        let last = path.rfind("::").map_or(0, |at| at + 2);
        let (import, code) = ("\nuse crate::", ";\nfn _of() { crate::");
        let names = [import.len() + last, import.len() + path.len() + code.len() + last].map(|at| at as u32);
        let found = self.name_targets_if_written(ws, &root, end, &format!("{import}{path}{code}{path} }}\n"), &names, overlays)?;
        found.into_iter().flatten().next()
    }
}
