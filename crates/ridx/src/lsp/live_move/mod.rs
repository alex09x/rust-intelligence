/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A session-local view of edits and moves between file modules. Refresh the active
//! file first when large batches arrive. Compiler results supersede only the files
//! whose current contents they cover. This view never marks an index or diagnostics ready.
mod answers;
mod expansions;
mod generic;
mod members;
mod refresh;
mod routes;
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
    deferred: BTreeSet<PathBuf>,
    // Unindexed modules must be rechecked when the parent adds or removes mod.
    module_parents: BTreeMap<PathBuf, [PathBuf; 2]>,
    focus: Option<PathBuf>,
    items: Vec<Moved>,
    generations: Vec<(u64, u64)>,
}

// Budget for parsing a single batch, not the lifetime of all cached files.
const BATCH: usize = 128;

impl Moves {
    pub fn disk_changed(&mut self, file: &Path, hash: u64) {
        if self.sources.get(file).is_none_or(|src| src.doc.content_hash != hash) {
            self.changed.insert(file.to_owned());
        }
    }

    // Coalesce notifications by path. Parse only a bounded batch on the request path.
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
                for f in params["changes"].as_array().into_iter().flatten() {
                    add(&f["uri"]);
                }
            }
            Some("workspace/didCreateFiles" | "workspace/didRenameFiles" | "workspace/didDeleteFiles") => {
                for f in params["files"].as_array().into_iter().flatten() {
                    for key in ["uri", "oldUri", "newUri"] {
                        add(&f[key]);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn refresh(&mut self, roots: &[(PathBuf, WorkspaceIndex)], ov: &OverlayManager) {
        if self.changed.is_empty() && self.sources.is_empty() && self.deferred.is_empty() {
            return;
        }
        let generations = roots.iter().map(|(_, ws)| (ws.instance_id(), ws.generation()));
        if !self.generations.iter().copied().eq(generations.clone()) {
            self.module_parents.clear();
            self.clients.clear();
            self.changed.append(&mut self.deferred);
            self.changed.extend(self.sources.keys().cloned());
            self.generations = generations.collect();
        }
        if self.changed.is_empty() {
            return;
        }
        let updated = self.refresh_batch(roots, ov);
        self.refresh_clients(roots, ov);
        if !updated {
            return;
        }
        self.items.clear();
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
        let Some(candidates) = dest.parent_files() else { return false };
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
