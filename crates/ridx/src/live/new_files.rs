/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Files that the index does not have yet: modules that are being written. The `mod` line of one is in a text that is newer than the
//! index, or it is not written so far. To the index such a file is empty, and all of its text is new.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ridx_format::{canonicalize_cached, raw_names, WorkspaceIndex};
use ridx_syntax::name_res::{CrateId, FileId, ModuleTree};
use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::SyntaxKind;

use super::parsed::CachedParsed;
use super::query::LiveDb;
use super::query_cfg::is_enabled_in;
use super::query_loc::lookup_live_text;
use super::query_state::LiveEngine;
use super::query_unit::{find_best_unit, score_unit};
use super::v5_db::RidxV5ItemDb;
use crate::overlay::OverlayManager;

/// How many new modules in each other are followed.
pub(super) const MAX_DEPTH: usize = 16;
/// The files of a folder that declare modules beside them, and the folders where each file can be the root of a crate.
const PARENTS: [&str; 3] = ["mod.rs", "lib.rs", "main.rs"];
const ROOTS: [&str; 4] = ["bin", "examples", "tests", "benches"];

/// What is open: the texts that were handed over, and those of the editor.
pub(super) type Open<'a> = (&'a HashMap<PathBuf, String>, Option<&'a OverlayManager>);

/// The folder of the module that `file` is, and its name: `src` and `made` for `src/made.rs` and for `src/made/mod.rs`.
fn place_of(file: &Path) -> Option<(&Path, &str)> {
    let place = if file.file_name()? == "mod.rs" { file.parent()? } else { file };
    Some((place.parent()?, place.file_stem()?.to_str()?))
}

/// The `mod` line of a module: the text that has it, and the byte of the name there. Each `#[cfg]` can have one.
type Line = (Arc<CachedParsed>, Vec<u32>);

/// Where a file belongs that the index does not have.
pub(super) struct NewFile {
    /// The unit that will compile it.
    pub unit: usize,
    /// The lines that lead to it from a file that the index has, and none while it has no line.
    lines: Vec<Line>,
}

/// Where `text` has the name of `mod name;`.
fn lines_of(text: &CachedParsed, name: &str) -> Option<Vec<u32>> {
    let st = text.tree();
    let lines = st.children(st.root()).filter(|&item| st.kind(item) == SyntaxKind::Module && st.child(item, SyntaxKind::ItemList).is_none());
    let names = lines.filter_map(|item| st.child(item, SyntaxKind::Name)).filter(|&known| norm_ident(st.text(known)) == name);
    Some(names.map(|known| st.range(known).start as u32).collect()).filter(|names: &Vec<u32>| !names.is_empty())
}

/// Whether a macro is called with `mod name;` in `text`, as `cfg_if!` is.
fn is_in_a_call(text: &CachedParsed, name: &str) -> bool {
    let st = text.tree();
    let mut calls = st.children(st.root()).filter(|&item| st.kind(item) == SyntaxKind::MacroCall).map(|call| st.text(call));
    calls.any(|call| {
        let has_line = |place: Range<usize>| call[..place.start].trim_end().ends_with("mod") && call[place.end..].trim_start().starts_with(';');
        raw_names::places(call, name).any(has_line)
    })
}

/// The folder that makes `file` the root of a crate: `tests` for `tests/api.rs`, `examples` for `examples/demo/main.rs`.
fn folder_of_target(file: &Path) -> Option<&Path> {
    let is_known = |folder: &&Path| folder.file_name().is_some_and(|name| ROOTS.iter().any(|known| name == *known));
    let folder = file.parent()?;
    Some(folder).filter(is_known).or_else(|| folder.parent().filter(|_| file.ends_with("main.rs")).filter(is_known))
}

impl LiveEngine {
    /// Whether a unit of the index has `file`, a path without links. Of one that declares nothing it has the hash alone.
    fn is_in_index(&self, ws: &WorkspaceIndex, file: &Path) -> bool {
        let units = &self.state.units_by_file;
        units.contains_key(file) || units.contains_key(&self.as_listed(file)) || ws.source_hash_for_file(&file.to_string_lossy()).is_some()
    }

    /// `file`, a path without links, as the index spells it: by the path of the workspace that it was made with. On Windows that one
    /// does not start with `\\?\`.
    fn as_listed(&self, file: &Path) -> PathBuf {
        file.strip_prefix(&self.src.canon_root).map_or_else(|_| file.to_path_buf(), |inside| self.src.ws_root.join(inside))
    }

    /// The text of `file` as it is now, open or on disk.
    fn text_now(&self, file: &Path, (manual, overlays): Open<'_>) -> Option<String> {
        lookup_live_text(file, file, manual, overlays).or_else(|| fs::read_to_string(file).ok())
    }

    /// The files that can declare the modules of `folder`, as they can be called.
    fn parents_in(folder: &Path) -> Vec<PathBuf> {
        let beside = folder.file_name().map(|name| folder.with_file_name(format!("{}.rs", name.to_string_lossy())));
        let mut parents: Vec<PathBuf> = PARENTS.iter().map(|parent| folder.join(parent)).chain(beside).collect();
        if folder_of_target(&folder.join(PARENTS[2])) == Some(folder) {
            let inside = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path());
            parents.extend(inside.filter(|path| path.extension().is_some_and(|extension| extension == "rs")));
        }
        parents
    }

    /// Where `file` belongs, a path without links that the index does not have: by its `mod` line in the texts as they are now, or by
    /// its folder while it has none. None of a file that is left out, as one for another platform.
    pub(super) fn place_of_new_file(&mut self, ws: &WorkspaceIndex, file: &Path, open: Open<'_>) -> Option<NewFile> {
        let is_source = file.extension().is_some_and(|extension| extension == "rs") && file.starts_with(&self.src.canon_root);
        if !is_source || !self.state.units_complete || self.is_in_index(ws, file) {
            return None;
        }
        let (mut module, mut lines) = (file.to_path_buf(), Vec::new());
        let unit = loop {
            let (folder, name) = place_of(&module)?;
            let mut declaring = None;
            for parent in Self::parents_in(folder).into_iter().filter(|parent| *parent != module) {
                let Some(text) = self.text_now(&parent, open).filter(|text| text.contains(name)) else { continue };
                let (is_indexed, id) = (self.is_in_index(ws, &parent), self.ensure_file_id(ws, &parent, &parent, open.0, open.1, None)?);
                if !is_indexed {
                    self.mark_new(id);
                }
                let indexed = self.indexed(id, None);
                let now = if *indexed.src == text { Arc::clone(&indexed) } else { self.changed(id, &text) };
                let Some(at) = lines_of(&now, name) else {
                    if is_indexed && is_in_a_call(&now, name) {
                        return None;
                    }
                    continue;
                };
                let listed = self.as_listed(&parent);
                let unit = if is_indexed { Some(find_best_unit(ws, &mut self.state, &listed, &parent, false)?) } else { None };
                // The line was there and compiled, but the index does not have the file: something else has left it out.
                let before = unit.and_then(|unit| Some((unit, lines_of(&indexed, name)?)));
                if before.is_some_and(|(unit, at)| self.unit_with(ws, unit, &[(Arc::clone(&indexed), at)]).is_some()) {
                    return None;
                }
                lines.push((now, at));
                declaring = Some((parent, unit));
                break;
            }
            match declaring {
                Some((_, Some(unit))) => break unit,
                Some((parent, None)) if lines.len() < MAX_DEPTH => module = parent,
                _ => break self.unit_by_folder(ws, file)?,
            }
        };
        Some(NewFile { unit: self.unit_with(ws, unit, &lines)?, lines })
    }

    /// The first unit that compiles all of `lines`, of the crate that `best` is a unit of: `#[cfg(test)] mod name;` is one of its tests.
    fn unit_with(&mut self, ws: &WorkspaceIndex, best: usize, lines: &[Line]) -> Option<usize> {
        let units = std::iter::once(best).chain((0..self.state.metas.len()).filter(|&unit| unit != best)).collect::<Vec<_>>();
        units.into_iter().find(|&unit| self.is_same_crate(ws, best, unit) && self.compiles(ws, unit, lines))
    }

    fn compiles(&self, ws: &WorkspaceIndex, unit: usize, lines: &[Line]) -> bool {
        let (db, krate) = (RidxV5ItemDb::view(ws, &self.src, &self.state), CrateId(unit as u32));
        lines.iter().all(|(text, places)| !text.src.contains("cfg") || places.iter().any(|&at| is_enabled_in(text.tree(), at, &db, krate)))
    }

    /// The unit whose root is in the closest folder around `file`, the library first. For the root of a crate of its own, as a new test is,
    /// one that can name what it can: another of its kind, or the tests of the library.
    fn unit_by_folder(&mut self, ws: &WorkspaceIndex, file: &Path) -> Option<usize> {
        let (mut best, targets) = (None, folder_of_target(file));
        for unit in 0..self.state.metas.len() {
            let package = self.state.metas[unit].source_root.as_deref().map(canonicalize_cached).filter(|package| file.starts_with(package));
            let Some((package, score)) = package.and_then(|package| Some((package, score_unit(ws, &mut self.state, unit)?))) else { continue };
            let meta = &self.state.metas[unit];
            let Some((root, folder)) = meta.root_rs_abs.as_deref().and_then(|root| Some((root, canonicalize_cached(root.parent()?)))) else { continue };
            let key = match targets {
                Some(targets) if folder == targets => (Reverse(package.as_os_str().len()), 0, score),
                Some(_) => (Reverse(package.as_os_str().len()), if !root.ends_with("lib.rs") { 3 } else { 2 - u8::from(meta.is_test_harness) }, score),
                // The root of a crate beside its `Cargo.toml` has the other targets in its folder too.
                None if !file.starts_with(&folder) || folder.join("Cargo.toml").is_file() => continue,
                None => (Reverse(folder.as_os_str().len()), 0, score),
            };
            if best.as_ref().is_none_or(|(known, _)| key < *known) {
                best = Some((key, unit));
            }
        }
        best.map(|(_, unit)| unit)
    }

    /// Whether both units compile the same crate, as a library and its tests are.
    fn is_same_crate(&mut self, ws: &WorkspaceIndex, one: usize, other: usize) -> bool {
        if one == other || self.state.metas[one].source_root != self.state.metas[other].source_root {
            return one == other;
        }
        self.state.ensure_meta(ws, one);
        self.state.ensure_meta(ws, other);
        let root = |unit: usize| self.state.metas[unit].root_rs_abs.as_deref();
        root(one).is_some() && root(one) == root(other)
    }

    /// Whether one of the new files `files` is the root of a crate by its folder, which can name the library.
    pub(super) fn has_target(&self, files: &[FileId]) -> bool {
        files.iter().any(|&file| folder_of_target(&self.src.path_of(file)).is_some())
    }

    /// Takes `file` for one that the index does not have.
    pub(super) fn mark_new(&mut self, file: FileId) {
        if self.new_files.insert(file) {
            self.indexed.remove(&file);
            self.changed.remove(&file);
            self.forget_fns(|key| key.file == file);
        }
    }

    /// The open files that the index does not have and that are modules of unit `r_idx`, or will be, when they declare something.
    pub(super) fn open_new_files(&mut self, ws: &WorkspaceIndex, r_idx: usize, open: Open<'_>) -> Vec<Arc<CachedParsed>> {
        let (manual, overlays) = open;
        let paths = manual.keys().cloned().chain(overlays.map_or_else(Vec::new, OverlayManager::open_file_paths).into_iter().map(PathBuf::from));
        let mut texts = Vec::new();
        for path in paths.collect::<Vec<_>>() {
            let canon = canonicalize_cached(&path);
            let Some(place) = self.place_of_new_file(ws, &canon, open) else { continue };
            if place.unit != r_idx && !(self.is_same_crate(ws, place.unit, r_idx) && self.compiles(ws, r_idx, &place.lines)) {
                continue;
            }
            let Some((file, text)) = self.ensure_file_id(ws, &canon, &canon, manual, overlays, None).zip(lookup_live_text(&path, &canon, manual, overlays)) else { continue };
            self.mark_new(file);
            texts.extend(Some(self.changed(file, &text)).filter(|text| !text.has_indexed_items));
        }
        texts
    }

    /// Adds to `changed` the new files on disk that modules of unit `r_idx` were found in when its map was made.
    pub(super) fn add_reached(&mut self, r_idx: usize, changed: &mut Vec<Arc<CachedParsed>>) {
        for file in self.dirty_crates.get(&r_idx).map_or_else(Vec::new, |krate| krate.reached.clone()) {
            if let Err(at) = changed.binary_search_by_key(&file, |known| known.file) {
                changed.splice(at..at, self.new_text_on_disk(file));
            }
        }
    }

    /// The new files that modules of `tree` are in and that `known` does not have.
    pub(super) fn find_reached(&mut self, ws: &WorkspaceIndex, tree: &ModuleTree, known: &[Arc<CachedParsed>]) -> Vec<Arc<CachedParsed>> {
        let mut files: Vec<FileId> = tree.modules.iter().map(|module| module.file).filter(|file| file.is_some()).collect();
        files.sort_unstable();
        files.dedup();
        files.retain(|&file| !known.iter().any(|text| text.file == file) && !self.is_in_index(ws, &canonicalize_cached(&self.src.path_of(file))));
        files.into_iter().filter_map(|file| self.new_text_on_disk(file)).collect()
    }

    /// The text of the new file `file` on disk, when it declares something.
    fn new_text_on_disk(&mut self, file: FileId) -> Option<Arc<CachedParsed>> {
        if !self.src.path_of(file).is_file() {
            return None;
        }
        self.src.refresh(file);
        let text = self.src.files[file.0 as usize].on_disk().0.to_string();
        self.mark_new(file);
        Some(self.changed(file, &text)).filter(|text| !text.has_indexed_items)
    }
}

impl LiveDb {
    /// Whether the index does not have `file` yet: a source file that is a module of one of its crates now, or will be with a `mod` line.
    pub fn is_new_file(&mut self, ws: &WorkspaceIndex, file: &str, overlays: Option<&OverlayManager>) -> bool {
        self.sync_engine(ws);
        let canon = canonicalize_cached(Path::new(file));
        self.engine.as_mut().is_some_and(|engine| engine.place_of_new_file(ws, &canon, (&self.manual_overlays, overlays)).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::super::meta::LineIndex;
    use super::*;

    #[test]
    fn a_module_has_its_place_and_its_line() {
        for (file, place) in [("src/made.rs", ("src", "made")), ("src/made/mod.rs", ("src", "made")), ("src/a/b.rs", ("src/a", "b"))] {
            assert_eq!(place_of(Path::new(file)), Some((Path::new(place.0), place.1)), "{file}");
        }
        let parsed = |text: &str| CachedParsed::indexed(FileId(0), Arc::new(text.to_string()), LineIndex::new(text), None);
        for (text, line, call) in [
            ("mod made;", true, false),
            ("use a;\n    pub(crate) mod  made ;\n", true, false),
            ("#[cfg(test)] mod made;", true, false),
            ("// mod made;\n", false, false),
            ("/* mod made; */", false, false),
            ("cfg_if! { if #[cfg(unix)] { mod made; } }", false, true),
            ("mod other { mod made; }", false, false),
            ("mod made { }", false, false),
            ("use mod_made; mod other;", false, false),
        ] {
            assert_eq!((lines_of(&parsed(text), "made").is_some(), is_in_a_call(&parsed(text), "made")), (line, call), "{text}");
        }
        for (file, folder) in [("tests/api.rs", Some("tests")), ("examples/demo/main.rs", Some("examples")), ("tests/common/mod.rs", None), ("src/bin/tool.rs", Some("src/bin"))] {
            assert_eq!(folder_of_target(Path::new(file)), folder.map(Path::new), "{file}");
        }
        assert_eq!((lines_of(&parsed("mod r#type;"), "type"), lines_of(&parsed("mod made;"), "mad")), (Some(vec![4]), None));
        assert_eq!(lines_of(&parsed("#[cfg(a)] mod made; mod made;"), "made"), Some(vec![14, 24]));
    }
}
