/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::path_text::path_matches;
use super::workspace_symbol_crates::{crate_entry_name, is_crate_entry};
use super::workspace_symbol_match::{contains_ascii_ci, is_fuzzy_subseq, ra_fuzzy_match};
use super::workspace_symbol_table::{entry_name, get_or_build_ws_defs, is_excluded_ws_kind, is_ra_type, CachedWsDefs, Sources, SymEntry};
#[cfg(test)]
use super::workspace_symbol_use::{declared_pub_super, use_is_pub};
use super::*;

fn is_type_or_mod_ws_kind(kind: DefKind) -> bool {
    matches!(
        kind,
        DefKind::Mod
            | DefKind::Struct
            | DefKind::Union
            | DefKind::Enum
            | DefKind::Trait
            | DefKind::TyAlias
            | DefKind::ForeignTy
            | DefKind::TraitAlias
            | DefKind::AssocTy
            | DefKind::Const
            | DefKind::Static
            | DefKind::AssocConst
            | DefKind::Macro
            | DefKind::ForeignMod
            | DefKind::OpaqueTy
    )
}

impl<'a> WorkspaceSymbol<'a> {
    /// What tells it from others. The name is a part of that: a crate root is listed under its crate's name and its target's dashed name
    /// (`search_stdin`, `search-stdin`), both at the root file's first position.
    fn place(&self) -> (std::path::PathBuf, u32, u32, &'a str) {
        (self.resolved_path(), self.span.start_line(), self.span.start_col(), self.name)
    }
}

impl WorkspaceIndex {
    /// Workspace symbols as rust-analyzer lists them: items and imports whose name contains the query as a smart-case
    /// subsequence, plus crates (dependencies included) whose name does, ordered by lowercased name and cut at
    /// `limit`; types first, every kind only when no type matches; the dependencies' and the standard library's
    /// symbols when nothing of the workspace matches (rust-analyzer's fallback to libraries: `Extend` lists
    /// `core::iter::Extend`, which prod-code reads to keep a generated name off the prelude's, issue #6).
    ///
    /// Before them come the items that are called as the query is, of every kind. A crate `rustls_platform_verifier` hid the function
    /// `platform`, as it has these letters.
    fn search_workspace_symbols_like_ra<'a>(&'a self, query: &str, limit: usize) -> Vec<WorkspaceSymbol<'a>> {
        let has_local = self.reader_is_dependency.iter().any(|&d| !d);
        let found = self.search_ra_defs(&get_or_build_ws_defs(self, has_local), query, limit);
        if found.is_empty() && has_local {
            return self.search_ra_defs(&get_or_build_ws_defs(self, false), query, limit);
        }
        found
    }

    /// rust-analyzer searches types first and all symbols only when no type matches.
    fn search_ra_defs<'a>(&'a self, cached: &CachedWsDefs, query: &str, limit: usize) -> Vec<WorkspaceSymbol<'a>> {
        let case_sensitive = query.chars().any(char::is_uppercase);
        // rust-analyzer leaves `__`-prefixed names (macro internals such as `__DeserializeWith`) out unless asked for.
        let skip_dunder = !query.starts_with("__");
        let is_match = |entry: SymEntry| {
            let name = entry_name(self, entry);
            !entry.is_in_method && !(skip_dunder && name.starts_with("__")) && ra_fuzzy_match(name, query, case_sensitive)
        };
        let mut matched = self.collect_symbols(cached, (&cached.types_by_name, true), &is_match, limit);
        if matched.is_empty() {
            matched = self.collect_symbols(cached, (&cached.all_by_name, false), &is_match, limit);
        }
        // Of those with this name, too, the types come first.
        let (named, is_named) = (cached.named(self, query), |entry: SymEntry| entry_name(self, entry) == query);
        let mut found = self.collect_symbols(cached, (named, true), &is_named, limit);
        let mut known: std::collections::HashSet<_> = found.iter().map(WorkspaceSymbol::place).collect();
        let others = self.collect_symbols(cached, (named, false), &is_named, limit);
        found.extend(others.into_iter().filter(|symbol| known.insert(symbol.place())));
        matched.retain(|symbol| !known.contains(&symbol.place()));
        // Hundreds of functions `new` leave room for the types that have these letters.
        found.truncate(limit.saturating_sub(matched.len()).max(limit.div_ceil(2)));
        found.extend(matched);
        found.truncate(limit);
        found
    }

    /// The symbols of those of `entries` that `is_it`, types alone when `only_types`.
    fn collect_symbols<'a>(
        &'a self,
        cached: &CachedWsDefs,
        (entries, only_types): (&[SymEntry], bool),
        is_it: &dyn Fn(SymEntry) -> bool,
        limit: usize,
    ) -> Vec<WorkspaceSymbol<'a>> {
        let (mut out, mut sources) = (Vec::new(), Sources::default());
        // One item compiled into several units (lib, lib test, bin) is one symbol: dedupe on the file it resolves to.
        let mut seen = std::collections::HashSet::new();
        for &entry in entries.iter().filter(|&&entry| is_it(entry)) {
            let mut symbol = self.ws_symbol_at(entry);
            let key = symbol.place();
            if seen.contains(&key) {
                continue;
            }
            // In a file that two modules have, an import can be of two kinds.
            let Some(kind) = cached.kind_of(self, entry, &mut sources).filter(|&kind| !only_types || is_ra_type(entry.def, kind)) else { continue };
            seen.insert(key);
            symbol.kind = kind;
            out.push(symbol);
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    fn ws_symbol_at(&self, entry: SymEntry) -> WorkspaceSymbol<'_> {
        let i = entry.reader as usize;
        let reader = &self.readers[i];
        let source_root = self.folder_of(i);
        let unit_key = self.unit_keys.get(i).and_then(|u| u.as_deref());
        let crate_name = reader.crate_name();
        if is_crate_entry(entry.def) {
            let name = crate_entry_name(reader, entry.def);
            let span = crate::format::Span::new(0, 1, 1, 1, name.len() as u32 + 1);
            return WorkspaceSymbol {
                crate_name,
                name,
                path: name,
                kind: DefKind::Mod,
                file: reader.get_file(0),
                span,
                signature: None,
                is_macro_expansion: false,
                source_root,
                unit_key,
            };
        }
        let def = &reader.definitions()[entry.def as usize];
        let span = def.span();
        WorkspaceSymbol {
            crate_name,
            name: reader.get_str(def.name_offset()),
            path: reader.get_str(def.path_offset()),
            kind: entry.kind.unwrap_or(DefKind::Use),
            file: reader.get_file(span.file_id()),
            span,
            signature: if def.sig_offset() != 0 { Some(reader.get_str(def.sig_offset())) } else { None },
            is_macro_expansion: def.is_macro_expansion(),
            source_root,
            unit_key,
        }
    }

    /// Workspace symbol search. A plain query follows rust-analyzer (see `search_workspace_symbols_like_ra`); an empty
    /// query or a path query (`a::b`) keeps the local-first substring search. A raw name is found with and without its
    /// `r#`.
    pub fn search_workspace_symbols<'a>(&'a self, query: &str, limit: usize) -> Vec<WorkspaceSymbol<'a>> {
        let query = &*crate::raw_names::shown(query);
        if !query.is_empty() && !query.contains("::") {
            return self.search_workspace_symbols_like_ra(query, limit);
        }
        let found = self.search_symbols_by_substring(query, limit, true);
        // A path naming a dependency's item (`rapidfire::mpsc::bounded`) is found there when nothing local matches, as
        // a plain name is (prod-code, m=23269: it came back empty, and only `bounded` found it).
        if found.is_empty() && query.contains("::") {
            return self.search_symbols_by_substring(query, limit, false);
        }
        found
    }

    /// The substring search of `search_workspace_symbols`: the workspace's crates only when `local_first` and it has
    /// any, every crate otherwise. A path query matches an item's path with its crate's name in front and the generic
    /// lists of its impl left out (`Receiver::recv_many` matches `mpsc::Receiver::<T>::recv_many`).
    fn search_symbols_by_substring<'a>(&'a self, query: &str, limit: usize, local_first: bool) -> Vec<WorkspaceSymbol<'a>> {
        let q_lower = query.to_ascii_lowercase();
        let q_bytes = q_lower.as_bytes();
        let is_path_query = query.contains("::");
        let has_local = local_first && self.reader_is_dependency.iter().any(|&d| !d);
        let multi_reader = self.readers.len() > 1;
        let mut results: Vec<WorkspaceSymbol<'a>> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for pass in 0..4u8 {
            if results.len() >= limit {
                break;
            }
            if pass > 0 && query.is_empty() {
                break;
            }
            if (pass == 1 || pass == 3) && query.len() < 2 {
                continue;
            }
            if pass == 3 && !results.is_empty() {
                break;
            }
            for (i, reader) in self.readers.iter().enumerate() {
                if has_local && self.reader_is_dependency.get(i).copied().unwrap_or(false) {
                    continue;
                }
                let crate_name = reader.crate_name();
                let source_root = self.folder_of(i);
                let unit_key = self.unit_keys.get(i).and_then(|u| u.as_deref());

                if multi_reader && (pass == 0 || pass == 1) && !crate_name.is_empty() {
                    let crate_matched = if pass == 0 { contains_ascii_ci(crate_name.as_bytes(), q_bytes) } else { is_fuzzy_subseq(crate_name, query) };
                    if crate_matched {
                        let root_file = reader.get_file(0);
                        if !root_file.is_empty() && seen.insert((crate_name, root_file, 1u32, 1u32)) {
                            results.push(WorkspaceSymbol {
                                crate_name,
                                name: crate_name,
                                path: crate_name,
                                kind: DefKind::Mod,
                                file: root_file,
                                span: crate::format::Span::new(0, 1, 1, 1, crate_name.len() as u32 + 1),
                                signature: None,
                                is_macro_expansion: false,
                                source_root,
                                unit_key,
                            });
                            if results.len() >= limit {
                                return results;
                            }
                        }
                    }
                }

                for def in reader.definitions() {
                    let kind = DefKind::from(def.kind);
                    if is_excluded_ws_kind(kind) {
                        continue;
                    }
                    if !query.is_empty() {
                        let is_type = is_type_or_mod_ws_kind(kind);
                        if (pass <= 1 && !is_type) || (pass >= 2 && is_type) {
                            continue;
                        }
                    }
                    let name = reader.get_str(def.name_offset());
                    if name.is_empty() {
                        continue;
                    }
                    let path = reader.get_str(def.path_offset());
                    let matched = if query.is_empty() {
                        true
                    } else if pass == 0 || pass == 2 {
                        contains_ascii_ci(name.as_bytes(), q_bytes)
                            || (!multi_reader && crate_name.eq_ignore_ascii_case(query) && contains_ascii_ci(path.as_bytes(), q_bytes))
                            || (is_path_query && path_matches(crate_name, path, query))
                    } else {
                        is_fuzzy_subseq(name, query)
                    };
                    if !matched {
                        continue;
                    }
                    let span = def.span();
                    let file = reader.get_file(span.file_id());
                    if !seen.insert((path, file, span.start_line(), span.start_col())) {
                        continue;
                    }
                    let signature = if def.sig_offset() != 0 { Some(reader.get_str(def.sig_offset())) } else { None };
                    results.push(WorkspaceSymbol { crate_name, name, path, kind, file, span, signature, is_macro_expansion: def.is_macro_expansion(), source_root, unit_key });
                    if results.len() >= limit {
                        return results;
                    }
                }
            }
        }
        results
    }
}

#[cfg(test)]
#[path = "workspace_symbol_tests.rs"]
mod tests;
