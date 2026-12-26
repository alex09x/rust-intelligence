/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The symbols of a workspace in the order of their names, for the search. Whether an import is one hangs on its visibility, which is in its
//! text alone. That is read when a query comes to the import: a large workspace has tens of thousands in the files of its dependencies.

use super::workspace_symbol_crates::{crate_entries, crate_entry_name, is_crate_entry};
use super::workspace_symbol_use::{child_item_of_private_import, declared_pub_super, import_target_kind, use_is_pub};
use crate::format::{is_source_of, DefKind};
use crate::{join_resolving_overlap, workspace::WorkspaceIndex};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

/// A symbol rust-analyzer's search covers: a workspace definition `(reader, definition)` or a crate root `(reader, CRATE_ROOT)`.
#[derive(Clone, Copy)]
pub(super) struct SymEntry {
    pub reader: u32,
    pub def: u32,
    /// The kind it is listed under, for an import that of what it imports. `None` for one that no query came to.
    pub kind: Option<DefKind>,
    /// Whether it is declared in the body of a method. rust-analyzer collects items declared in the bodies of module-level functions, not in method
    /// bodies. It is found by its whole name.
    pub is_in_method: bool,
}

pub(super) struct CachedWsDefs {
    /// Every symbol, dependencies' crate roots included, ordered by lowercased name.
    pub all_by_name: Vec<SymEntry>,
    /// The type-like subset rust-analyzer searches first (its default `only_types` search kind), and the imports that can be of it.
    pub types_by_name: Vec<SymEntry>,
    /// The kinds of the imports that a query came to, `None` for those that are no symbols.
    imports: Mutex<HashMap<(u32, u32), Option<DefKind>>>,
}

/// The files that were read for a query: the number of the reader, and that of the file in it.
pub(super) type Sources = HashMap<(u32, u32), Option<String>>;

/// The name an entry is matched and ordered by; a raw identifier counts by its name (`async` for `r#async`), as in rust-analyzer.
pub(super) fn entry_name(ws: &WorkspaceIndex, e: SymEntry) -> &str {
    let reader = &ws.readers[e.reader as usize];
    if is_crate_entry(e.def) {
        crate_entry_name(reader, e.def)
    } else {
        let name = reader.get_str(reader.definitions()[e.def as usize].name_offset());
        name.strip_prefix("r#").unwrap_or(name)
    }
}

/// What rust-analyzer's `only_types` search returns: types, traits, type aliases and crates, not modules.
pub(super) fn is_ra_type(def: u32, kind: DefKind) -> bool {
    is_crate_entry(def)
        || matches!(kind, DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::Trait | DefKind::TraitAlias | DefKind::TyAlias | DefKind::AssocTy | DefKind::ForeignTy)
}

impl CachedWsDefs {
    /// The symbols that are called `name`, in lower or upper case.
    pub fn named(&self, ws: &WorkspaceIndex, name: &str) -> &[SymEntry] {
        let start = self.all_by_name.partition_point(|&entry| compare_names(entry_name(ws, entry), name).is_lt());
        let count = self.all_by_name[start..].partition_point(|&entry| compare_names(entry_name(ws, entry), name).is_eq());
        &self.all_by_name[start..start + count]
    }

    /// The kind of `entry`, or `None` for an import that is no symbol.
    pub fn kind_of(&self, ws: &WorkspaceIndex, entry: SymEntry, sources: &mut Sources) -> Option<DefKind> {
        let key = (entry.reader, entry.def);
        let known = || self.imports.lock().unwrap_or_else(|e| e.into_inner()).get(&key).copied();
        entry.kind.or_else(|| {
            known().unwrap_or_else(|| {
                let kind = kind_of_import(ws, key, sources);
                self.imports.lock().unwrap_or_else(|e| e.into_inner()).insert(key, kind);
                kind
            })
        })
    }
}

/// The name of the last segment of what an import has for its path, when that is another one than its own.
fn is_renamed(name: &str, target: &str) -> bool {
    target.rsplit("::").next().is_some_and(|last| !last.is_empty() && last != name)
}

/// The kind under which the import `def` is a symbol. rust-analyzer lists re-exports (`pub use a::B;`) and renaming imports
/// (`use a::B as C;`), not plain private imports, except a private import of a child's `pub(super)` item, which keeps the item's explicit
/// visibility.
fn kind_of_import(ws: &WorkspaceIndex, (idx, def): (u32, u32), sources: &mut Sources) -> Option<DefKind> {
    let reader = &ws.readers[idx as usize];
    let def = &reader.definitions()[def as usize];
    let target = if def.sig_offset() != 0 { reader.get_str(def.sig_offset()) } else { "" };
    let mut has = |file: u32, is_it: &dyn Fn(&str) -> bool| sources.entry((idx, file)).or_insert_with(|| source_of(ws, idx as usize, file)).as_deref().is_some_and(is_it);
    let span = def.span();
    let is_symbol = is_renamed(reader.get_str(def.name_offset()), target)
        || has(span.file_id(), &|src| use_is_pub(src, span.start_line(), span.start_col()))
        || child_item_of_private_import(reader, reader.get_str(def.path_offset()), target).is_some_and(|(file, line, col)| has(file, &|src| declared_pub_super(src, line, col)));
    is_symbol.then(|| if target.is_empty() { DefKind::Use } else { import_target_kind(ws, reader, target) })
}

/// The text of the file with the number `file` in the reader `idx`, as it was indexed when that is known.
fn source_of(ws: &WorkspaceIndex, idx: usize, file: u32) -> Option<String> {
    let reader = &ws.readers[idx];
    let (name, recorded) = (reader.get_file(file), reader.file_source_hash(file));
    let Some(folder) = ws.folder_of(idx) else { return ws.read_source_file(name) };
    let path = join_resolving_overlap(folder, Path::new(name));
    let on_disk = std::fs::read_to_string(&path).ok();
    if on_disk.as_ref().is_some_and(|text| recorded == 0 || is_source_of(recorded, text.as_bytes())) {
        return on_disk;
    }
    // Another text since, or none.
    ws.source_snapshot(Some(&path), recorded).or(on_disk)
}

pub(super) fn get_or_build_ws_defs(ws: &WorkspaceIndex, has_local: bool) -> Arc<CachedWsDefs> {
    type CacheKey = (u64, bool);
    static CACHE: OnceLock<Mutex<HashMap<CacheKey, Arc<CachedWsDefs>>>> = OnceLock::new();
    // Every reader's definition table (address and length) identifies the workspace: entries index into them.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for r in &ws.readers {
        std::hash::Hash::hash(&(r.definitions().as_ptr() as usize, r.definitions().len(), r.crate_name()), &mut hasher);
    }
    let key = (std::hash::Hasher::finish(&hasher), has_local);
    let mutex = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = mutex.lock() {
        if let Some(found) = guard.get(&key) {
            return Arc::clone(found);
        }
    }
    let readers: Vec<usize> = (0..ws.readers.len()).filter(|&i| !has_local || !ws.reader_is_dependency.get(i).copied().unwrap_or(false)).collect();
    // The dependencies of a large workspace have a million names and more.
    let parts = parts_of(&readers, |&i| ws.readers[i].definitions().len());
    let sorted = std::thread::scope(|scope| {
        let parts: Vec<_> = parts.into_iter().map(|part| scope.spawn(move || sorted_entries(ws, part))).collect();
        parts.into_iter().map(|part| part.join().unwrap_or_default()).collect::<Vec<_>>()
    });
    let mut by_name = sorted.concat();
    by_name.extend(crate_entries(ws).into_iter().map(|(reader, def)| SymEntry { reader, def, kind: Some(DefKind::Mod), is_in_method: false }));
    // Stable sort: equal lowercased names keep index order. The parts are in order already.
    by_name.sort_by(|&a, &b| compare_names(entry_name(ws, a), entry_name(ws, b)));
    let types_by_name = by_name.iter().copied().filter(|entry| !entry.is_in_method && entry.kind.is_none_or(|kind| is_ra_type(entry.def, kind))).collect();
    let built = Arc::new(CachedWsDefs { all_by_name: by_name, types_by_name, imports: Mutex::default() });
    if let Ok(mut guard) = mutex.lock() {
        if guard.len() >= 16 {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&built));
    }
    built
}

/// `items` in as many parts as are worth a thread each, of about the same size.
fn parts_of<T>(items: &[T], size: impl Fn(&T) -> usize) -> Vec<&[T]> {
    const WORTH_A_THREAD: usize = 20_000;
    let all: usize = items.iter().map(&size).sum();
    let threads = std::thread::available_parallelism().map_or(1, usize::from).min(8).min(all / WORTH_A_THREAD + 1);
    let (mut parts, mut start, mut taken) = (Vec::new(), 0, 0);
    for (at, item) in items.iter().enumerate() {
        taken += size(item);
        if taken * threads >= all.max(1) && at + 1 < items.len() {
            parts.push(&items[start..=at]);
            (start, taken) = (at + 1, 0);
        }
    }
    parts.push(&items[start..]);
    parts
}

/// Orders two names as if they were in lowercase, without a copy of either.
fn compare_names(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase()));
    }
    a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase))
}

/// The symbols of `readers`, ordered by their names.
fn sorted_entries(ws: &WorkspaceIndex, readers: &[usize]) -> Vec<SymEntry> {
    let mut by_name: Vec<SymEntry> = Vec::new();
    let mut seen = HashSet::new();
    for &i in readers {
        let reader = &ws.readers[i];
        for (d_idx, def) in reader.definitions().iter().enumerate() {
            let kind = DefKind::from(def.kind);
            let name = reader.get_str(def.name_offset());
            // No globs or `self`; which of the others are symbols `kind_of_import` tells.
            let is_named_import = kind == DefKind::Use && !matches!(name, "*" | "_" | "self");
            if (is_excluded_ws_kind(kind) && !is_named_import) || name.is_empty() {
                continue;
            }
            let path = reader.get_str(def.path_offset());
            let span = def.span();
            // rustc's test descriptor: a `const` named like its `#[test]` function, spanning the attribute, or sharing
            // the function's path (a `const` and a `fn` never share one otherwise) where a macro wrote both.
            let width = span.end_col().saturating_sub(span.start_col()) as usize;
            let spans_attr = span.start_line() == span.end_line() && width != name.chars().count() && width != name.chars().count() + 2;
            if kind == DefKind::Const && (spans_attr || reader.has_multiple_definitions_at_path(path)) {
                continue;
            }
            let around = path.rsplit_once("::").and_then(|(parent, _)| reader.find_definition_by_path(parent));
            let is_in_method = around.is_some_and(|around| DefKind::from(around.kind) == DefKind::AssocFn);
            let file = reader.get_file(span.file_id());
            // Of the units that compile it: two crates can have one path at one place of files with one name.
            if !seen.insert((ws.folder_of(i), path, file, span.start_line(), span.start_col())) {
                continue;
            }
            by_name.push(SymEntry { reader: i as u32, def: d_idx as u32, kind: (!is_named_import).then_some(kind), is_in_method });
        }
    }
    by_name.sort_by(|&a, &b| compare_names(entry_name(ws, a), entry_name(ws, b)));
    by_name
}

pub(super) fn is_excluded_ws_kind(kind: DefKind) -> bool {
    matches!(
        kind,
        DefKind::TyParam
            | DefKind::LifetimeParam
            | DefKind::ConstParam
            | DefKind::Local
            | DefKind::Field
            | DefKind::Use
            | DefKind::ExternCrate
            | DefKind::Impl
            | DefKind::Closure
            | DefKind::AnonConst
            | DefKind::InlineConst
            | DefKind::StructCtor
            | DefKind::VariantCtor
    )
}
