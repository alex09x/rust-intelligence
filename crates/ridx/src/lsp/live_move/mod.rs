/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A small, session-local view of moves between file modules. A request sees either the
//! last complete event batch or its replacement. Compiler results supersede only the files
//! whose current contents they cover. This view never marks an index or diagnostics ready.
mod answers;
mod expansions;
mod generic;
mod members;
mod source;
mod surface;
#[cfg(test)]
mod tests;
pub(crate) use answers::handles;

use super::protocol::{path_to_uri, uri_to_path};
use crate::overlay::OverlayManager;
use ridx_format::{DefKind, WorkspaceIndex};
use serde_json::{json, Value};
use source::{Item, Source};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

struct Hit {
    start: usize,
    end: usize,
    declaration: bool,
    implementation: bool,
}

struct Moved {
    from: PathBuf,
    to: PathBuf,
    item: Item,
    original: (u32, u32),
    krate: String,
    hits: BTreeMap<PathBuf, Vec<Hit>>,
}

#[derive(Default)]
pub(crate) struct Moves {
    changed: BTreeSet<PathBuf>,
    sources: BTreeMap<PathBuf, Source>,
    clients: BTreeMap<PathBuf, Source>,
    items: Vec<Moved>,
    generations: Vec<(u64, u64)>,
}

const MAX_FILES: usize = 128;

impl Moves {
    pub fn disk_changed(&mut self, file: &Path, hash: u64) {
        if self.sources.get(file).is_none_or(|src| src.doc.content_hash != hash) {
            self.changed.insert(file.to_owned());
        }
    }

    // Do no I/O in the notification path. In particular a checkout can send thousands
    // of changes. Leave such batches to the normal asynchronous indexer.
    pub fn observe(&mut self, msg: &Value) {
        let params = &msg["params"];
        let mut add = |v: &Value| {
            if let Some(uri) = v.as_str().filter(|s| s.starts_with("file:") && s.ends_with(".rs")) {
                self.changed.insert(PathBuf::from(uri_to_path(uri)));
            }
        };
        match msg["method"].as_str() {
            Some("textDocument/didOpen" | "textDocument/didChange" | "textDocument/didSave" | "textDocument/didClose") => add(&params["textDocument"]["uri"]),
            Some("workspace/didChangeWatchedFiles") => {
                for f in params["changes"].as_array().into_iter().flatten().take(MAX_FILES + 1) {
                    add(&f["uri"]);
                }
                if params["changes"].as_array().is_some_and(|a| a.len() > MAX_FILES) {
                    *self = Self::default();
                }
            }
            Some("workspace/didCreateFiles" | "workspace/didRenameFiles" | "workspace/didDeleteFiles") => {
                for f in params["files"].as_array().into_iter().flatten().take(MAX_FILES + 1) {
                    for key in ["uri", "oldUri", "newUri"] {
                        add(&f[key]);
                    }
                }
            }
            _ => {}
        }
        if self.changed.len() > MAX_FILES {
            *self = Self::default();
        }
    }

    pub fn refresh(&mut self, roots: &[(PathBuf, WorkspaceIndex)], ov: &OverlayManager) {
        if self.changed.is_empty() && self.sources.is_empty() {
            return;
        }
        let generations = roots.iter().map(|(_, ws)| (ws.instance_id(), ws.generation()));
        if !self.generations.iter().copied().eq(generations.clone()) {
            self.clients.clear();
            self.changed.extend(self.sources.keys().cloned());
            self.generations = generations.collect();
        }
        if self.changed.is_empty() {
            return;
        }
        let mut updated = false;
        let mut remaining = 4_000_000usize;
        let mut pending = std::mem::take(&mut self.changed);
        let mut visited = BTreeSet::new();
        while let Some(file) = pending.pop_first() {
            let file = ridx_format::canonicalize_best_effort(&file);
            if !visited.insert(file.clone()) {
                continue;
            }
            if visited.len() > MAX_FILES {
                *self = Self::default();
                return;
            }
            updated |= self.sources.remove(&file).is_some();
            let Some((root, ws)) = roots.iter().filter(|(p, _)| file.starts_with(p)).max_by_key(|(p, _)| p.as_os_str().len()) else { continue };
            if !super::reindex::is_checked_source(root, &file) || super::reindex::is_cached_source(&file) {
                continue;
            }
            if let Some(src) = Source::read(&file, root, ws, ov, false) {
                let Some(left) = remaining.checked_sub(src.doc.text.len()) else {
                    *self = Self::default();
                    return;
                };
                remaining = left;
                // A consumer may be the only document reopened after a restart.
                // Inspect its directly imported workspace modules once, without walking dependencies.
                let related = ov.get(&file.to_string_lossy()).map(|_| src.imported_files(ws)).unwrap_or_default();
                for dest in src.destinations().chain(related).take(MAX_FILES) {
                    if !visited.contains(&dest) && ridx_format::canonicalize_best_effort(&dest) == dest && (dest.is_file() || ov.get(&dest.to_string_lossy()).is_some()) {
                        pending.insert(dest);
                    }
                }
                self.sources.insert(file, src);
                updated = true;
            }
        }
        self.refresh_clients(roots, ov);
        if !updated {
            return;
        }
        self.items.clear();
        if self.sources.len() > MAX_FILES || self.sources.values().map(|s| s.doc.text.len()).sum::<usize>() > 4_000_000 {
            self.sources.clear();
            self.clients.clear();
            return;
        }
        if self.sources.values().map(|s| s.removed.len()).sum::<usize>() > 64 {
            return;
        }
        for (from, src) in &self.sources {
            for old in &src.removed {
                let mut candidates = self
                    .sources
                    .iter()
                    .filter(|(_, s)| s.root == src.root)
                    .flat_map(|(path, s)| s.added.iter().map(move |item| (path, s, item)))
                    .filter(|(_, _, item)| item.kind == old.kind && item.name == old.name && item.signature == old.signature);
                let Some((to, dest, item)) = candidates.next() else { continue };
                if candidates.next().is_some() || !self.linked(to, dest, ov) {
                    continue;
                }
                if self.sources.values().filter(|s| s.root == src.root).flat_map(|s| &s.removed).filter(|i| i.signature == old.signature).count() != 1 {
                    continue;
                }
                let Some((_, ws)) = roots.iter().find(|(r, _)| r == &dest.root) else { continue };
                let krate = crate_name(ws, to, &dest.base).unwrap_or_default();
                if dest.base != src.base && (krate.is_empty() || !ws.extern_crate_names_for_file(&from.to_string_lossy()).is_some_and(|names| names.contains(&krate.as_str()))) {
                    continue;
                }
                let mut hits = BTreeMap::new();
                for (path, other) in &self.sources {
                    if other.root != src.root {
                        continue;
                    }
                    if other.base != dest.base && !ws.extern_crate_names_for_file(&path.to_string_lossy()).is_some_and(|names| names.contains(&krate.as_str())) {
                        continue;
                    }
                    let found = other.occurrences(dest, item, &krate);
                    if !found.is_empty() {
                        hits.insert(path.clone(), found);
                    }
                }
                self.items.push(Moved { from: from.clone(), to: to.clone(), item: item.clone(), original: old.position, krate, hits });
            }
        }
        // The next move often selects a declaration whose line shifted when its neighbour
        // was cut. Its old references still belong to it, but its location has changed.
        let changed: BTreeSet<_> = self.items.iter().flat_map(|m| [m.from.clone(), m.to.clone()]).collect();
        for path in changed {
            let src = &self.sources[&path];
            if src.shifted.len() > 32 {
                continue;
            }
            for (item, original) in &src.shifted {
                let mut hits = BTreeMap::new();
                for (file, other) in &self.sources {
                    if other.base != src.base {
                        continue;
                    }
                    let found = other.occurrences(src, item, "");
                    if !found.is_empty() {
                        hits.insert(file.clone(), found);
                    }
                }
                self.items.push(Moved { from: path.clone(), to: path.clone(), item: item.clone(), original: *original, krate: String::new(), hits });
            }
        }
    }

    // A loose file next to the crate is not a module. Require a unique declaration in
    // the parent, including a declaration typed in an unsaved editor buffer.
    fn linked(&self, path: &Path, dest: &Source, ov: &OverlayManager) -> bool {
        let Some((name, parents)) = dest.module.split_last() else { return true };
        let parent_dir = parents.iter().fold(dest.base.clone(), |p, s| p.join(s));
        let candidates = if parents.is_empty() { [parent_dir.join("lib.rs"), parent_dir.join("main.rs")] } else { [parent_dir.with_extension("rs"), parent_dir.join("mod.rs")] };
        let alternate = if path.ends_with("mod.rs") { parent_dir.join(format!("{name}.rs")) } else { parent_dir.join(name).join("mod.rs") };
        if alternate.is_file() || ov.get(&alternate.to_string_lossy()).is_some() {
            return false;
        }
        let mut count = 0;
        for p in candidates {
            if let Some(src) = self.sources.get(&p) {
                count += src.modules.iter().filter(|m| *m == name).count();
            } else if let Some(text) = ov.get(&p.to_string_lossy()).map(|o| o.text.clone()).or_else(|| std::fs::read_to_string(p).ok()) {
                count += source::declarations(&text).1.iter().filter(|m| *m == name).count();
            }
        }
        count == 1
    }
}

fn crate_name(ws: &WorkspaceIndex, file: &Path, base: &Path) -> Option<String> {
    if let Some(i) = ws.reader_index_for_file(&file.to_string_lossy()) {
        return Some(ws.readers()[i].crate_name().to_owned());
    }
    let dir = base.parent()?;
    let mut readers = ws.readers().iter().enumerate().filter(|(i, _)| ws.source_root_at(*i) == Some(dir)).map(|(_, r)| r.crate_name());
    let name = readers.next()?;
    readers.all(|s| s == name).then(|| name.to_owned())
}
