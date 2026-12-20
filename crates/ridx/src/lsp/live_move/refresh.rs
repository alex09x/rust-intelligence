/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Bound the amount of work per request independently of the resident sources.
//! Large notification batches stay queued. A request for a queued or displaced
//! file brings it and its explicit imports to the front.
use super::*;

const SOURCE_BUDGET: usize = 4_000_000;
const CLIENT_BUDGET: usize = 2_000_000;

// Account for the maps and syntax information held even by tiny/empty files.
fn cost(src: &Source) -> usize {
    src.doc.text.len() + 1024
}

fn workspace<'a>(roots: &'a [(PathBuf, WorkspaceIndex)], p: &Path) -> Option<&'a (PathBuf, WorkspaceIndex)> {
    roots.iter().filter(|(root, _)| p.starts_with(root)).max_by_key(|(root, _)| root.as_os_str().len())
}

impl Moves {
    pub(super) fn refresh_batch(&mut self, roots: &[(PathBuf, WorkspaceIndex)], ov: &OverlayManager) -> bool {
        let mut urgent = BTreeSet::new();
        for (path, parents) in &self.module_parents {
            if parents.iter().any(|p| self.changed.contains(p)) {
                self.changed.insert(path.clone());
            }
        }
        // Never leave stale answers from the tail of the queue in memory.
        let mut updated = false;
        self.sources.retain(|p, _| {
            if self.changed.contains(p) {
                urgent.insert(p.clone());
                updated = true;
                false
            } else {
                true
            }
        });
        let mut used = self.sources.values().map(cost).sum::<usize>();
        let mut visited = BTreeSet::new();
        let mut imports = BTreeSet::new();
        let mut client_bytes = self.clients.values().map(cost).sum::<usize>();
        let mut focus = self.focus.clone().filter(|p| self.changed.contains(p));
        let mut pinned = BTreeSet::new();
        if let Some(path) = &self.focus {
            pinned.insert(path.clone());
        }
        for _ in 0..BATCH {
            let Some(path) = focus.take().or_else(|| urgent.pop_first()).or_else(|| self.changed.pop_first()) else { break };
            self.changed.remove(&path);
            let file = ridx_format::canonicalize_best_effort(&path);
            if !visited.insert(file.clone()) {
                continue;
            }
            self.deferred.remove(&file);
            if let Some(old) = self.sources.remove(&file) {
                used -= cost(&old);
                updated = true;
            }
            let Some((root, ws)) = workspace(roots, &file) else { continue };
            if !super::super::reindex::is_checked_source(root, &file) || super::super::reindex::is_cached_source(&file) {
                continue;
            }
            if let Some(old) = self.clients.remove(&file) {
                client_bytes -= cost(&old);
            }
            let open = ov.get(&file.to_string_lossy());
            let dirty = Source::read(&file, root, ws, ov, false);
            let clean = dirty.is_none();
            let Some(src) = dirty.or_else(|| {
                if !imports.contains(&file) && !open.is_some_and(|doc| doc.text.contains("::") || doc.text.contains("use")) {
                    return None;
                }
                Source::read(&file, root, ws, ov, true)
            }) else {
                continue;
            };
            if !src.indexed {
                if let Some(parents) = src.parent_files().filter(|_| self.module_parents.len() < SOURCE_BUDGET / 1024) {
                    self.module_parents.insert(file.clone(), parents);
                }
                if !self.linked(&file, &src, ov) {
                    continue;
                }
            }
            let weight = cost(&src);
            if clean && client_bytes + weight > CLIENT_BUDGET {
                continue;
            }
            if !clean && used + weight > SOURCE_BUDGET && pinned.contains(&file) {
                // Displace only enough entries for the requested file, never reset the cache.
                while used + weight > SOURCE_BUDGET {
                    let Some(p) = self.sources.keys().rev().find(|p| !pinned.contains(*p)).cloned() else { break };
                    let old = self.sources.remove(&p).unwrap();
                    used -= cost(&old);
                    self.deferred.insert(p);
                    updated = true;
                }
            }
            if !clean && used + weight > SOURCE_BUDGET {
                self.deferred.insert(file);
                continue;
            }
            let related = if open.is_some() || imports.contains(&file) { src.imported_files(ws) } else { BTreeSet::new() };
            imports.extend(related.iter().cloned());
            if self.focus.as_ref() == Some(&file) {
                pinned.extend(related.iter().cloned());
            }
            for dest in src.destinations().filter(|_| !clean).chain(related).take(BATCH) {
                if !visited.contains(&dest) && ridx_format::canonicalize_best_effort(&dest) == dest && (dest.is_file() || ov.get(&dest.to_string_lossy()).is_some()) {
                    urgent.insert(dest);
                }
            }
            if clean {
                client_bytes += weight;
                self.clients.insert(file, src);
            } else {
                used += weight;
                self.sources.insert(file, src);
                updated = true;
            }
        }
        self.changed.append(&mut urgent);
        updated
    }

    pub(crate) fn prioritize(&mut self, msg: &Value) {
        let next = msg["params"]["textDocument"]["uri"].as_str().filter(|s| s.starts_with("file:")).map(|s| ridx_format::canonicalize_cached(Path::new(&uri_to_path(s))));
        if let Some(p) = &next {
            if self.deferred.contains(p) || (!self.deferred.is_empty() && self.focus != next) {
                self.changed.insert(p.clone());
            }
        }
        self.focus = next;
    }

    pub(super) fn refresh_clients(&mut self, roots: &[(PathBuf, WorkspaceIndex)], ov: &OverlayManager) {
        let changed_rules = self.sources.values().any(|s| !s.changed_rules.is_empty());
        if !changed_rules && !self.sources.values().any(|s| s.api.overlaid || !s.api.accesses.is_empty() || s.api.declarations.iter().any(|d| d.kind == surface::Kind::Struct)) {
            self.clients.clear();
            return;
        }
        let mut open: BTreeSet<_> = ov.open_file_paths().into_iter().map(|p| ridx_format::canonicalize_best_effort(Path::new(&p))).collect();
        self.clients
            .retain(|p, s| !self.sources.contains_key(p) && !self.changed.contains(p) && ov.get(&p.to_string_lossy()).is_none_or(|doc| doc.content_hash == s.doc.content_hash));
        let mut remaining = CLIENT_BUDGET.saturating_sub(self.clients.values().map(cost).sum());
        let first = self.focus.as_ref().and_then(|p| open.take(p));
        for p in first.into_iter().chain(open) {
            if self.clients.contains_key(&p) || self.sources.contains_key(&p) {
                continue;
            }
            let Some(doc) = ov.get(&p.to_string_lossy()) else { continue };
            if doc.text.len() + 1024 > remaining || !(doc.text.contains("use") || doc.text.contains("::") || changed_rules && doc.text.contains('!')) {
                continue;
            }
            let Some((root, ws)) = workspace(roots, &p) else { continue };
            if let Some(src) = Source::read(&p, root, ws, ov, true) {
                remaining -= cost(&src);
                self.clients.insert(p, src);
            }
        }
        if changed_rules {
            // A closed intermediate module may invoke an edited macro. Follow
            // explicit workspace imports, never scan the filesystem or read
            // a stale disk copy over an open buffer.
            let mut paths = BTreeSet::new();
            for src in self.sources.values().chain(self.clients.values()) {
                if let Some((_, ws)) = workspace(roots, &src.root) {
                    paths.extend(src.imported_files(ws));
                }
                if paths.len() >= BATCH {
                    break;
                }
            }
            for p in paths.into_iter().take(BATCH) {
                if self.clients.contains_key(&p) || self.sources.contains_key(&p) || ov.get(&p.to_string_lossy()).is_some() {
                    continue;
                }
                let Some((root, ws)) = workspace(roots, &p) else { continue };
                if ridx_format::canonicalize_best_effort(&p) != p || !std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() + 1024 <= remaining as u64) {
                    continue;
                }
                if let Some(src) = Source::read(&p, root, ws, ov, true).filter(|s| cost(s) <= remaining) {
                    remaining -= cost(&src);
                    self.clients.insert(p, src);
                }
            }
        }
        expansions::refresh(self, roots);
    }
}
