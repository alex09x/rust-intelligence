/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Scoped qualifier resolution: resolves path qualifiers (e.g. `range::`, `crate::foo::`)
//! respecting Rust's lexical and module visibility hierarchy:
//! 1. File scope: local `mod`, local items, and local `use` declarations in `file`.
//! 2. Crate scope: file's enclosing module and crate root (`crate::<qual>`).
//! 3. Prelude: standard library prelude 2021/2024 types and traits.
//! 4. External dependencies: crates in dependencies.
//! 5. Sysroot: standard library (`core`, `alloc`, `std`) if explicitly prefixed or requested.
//! 6. Fallback: single unique workspace match.

use super::prelude::prelude_candidate_paths;
use super::root_items::{is_type_or_module, Namespace};
use super::WorkspaceIndex;
use crate::format::{DefEntry, DefKind, ItemVis, UseOwner};
use crate::item_path;
use crate::reader::ResolvedDefinition;

impl WorkspaceIndex {
    // rustc flattens public reexports in the module's use table. An item
    // exported through several globs need not have a definition at module::name.
    fn glob_export(&self, from: usize, import: u32, module: &str, name: &str) -> Option<ResolvedDefinition<'_>> {
        let krate = module.split("::").next().unwrap_or(module);
        let modules = self.readers_for_crate_fast(krate);
        // A crate name alone cannot select between versions or build targets.
        let source = &self.readers[from];
        let unit = if modules.len() > 1 && krate != source.crate_name() {
            let glob = source.uses_iter().find(|u| u.def_index == Some(import) && u.is_glob())?;
            Some(source.ty_arena().def(glob.type_def?)?.extern_unit?)
        } else {
            None
        };
        for &idx in modules.iter() {
            if (krate == source.crate_name() && idx != from) || unit.is_some_and(|key| self.unit_keys.get(idx).and_then(|s| s.as_deref()) != Some(key)) {
                continue;
            }
            let reader = &self.readers[idx];
            let owner = if module == krate {
                UseOwner::CrateRoot
            } else {
                let Some(id) = reader.definition_index_by_path(&reader.recorded(module)) else { continue };
                UseOwner::Def(id)
            };
            let Some(binding) = reader.use_by_name(owner, name).filter(|u| u.vis == ItemVis::Public) else { continue };
            if let Some(def) = binding.type_def.and_then(|target| self.use_target(idx, target, Namespace::Types)) {
                return is_type_or_module(def.kind).then_some(def);
            }
        }
        None
    }

    /// What the path `rest` names inside the module or type `def`.
    pub(super) fn item_inside(&self, def: &ResolvedDefinition<'_>, rest: &str) -> Option<ResolvedDefinition<'_>> {
        let krate = def.reader_idx.map_or("", |i| self.readers[i].crate_name());
        let within = if krate.is_empty() { std::borrow::Cow::Borrowed(def.path) } else { item_path::full(def.path, krate) };
        self.find_definition_by_path(&format!("{within}::{rest}"))
    }

    fn resolve_file_item<'a>(&'a self, idx: usize, def: &'a DefEntry, rest_opt: Option<&str>) -> Option<ResolvedDefinition<'a>> {
        let kind = DefKind::from(def.kind);
        if kind == DefKind::Use {
            let resolved = self.make_resolved_definition(idx, def);
            let target_opt = self.imported(&resolved, 0).or_else(|| self.find_indexed_definition_at(resolved.file, resolved.start_line, resolved.start_col));
            if let Some(target) = target_opt {
                if target.kind == DefKind::Use
                    || target.kind == DefKind::Local
                    || (target.file == resolved.file && target.start_line == resolved.start_line && target.start_col == resolved.start_col)
                {
                    return None;
                }
                if let Some(rest) = rest_opt {
                    return self.item_inside(&target, rest);
                } else {
                    return Some(target);
                }
            }
            return None;
        } else if matches!(kind, DefKind::Mod | DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::Trait | DefKind::TyAlias) {
            let local_def = self.make_resolved_definition(idx, def);
            if let Some(rest) = rest_opt {
                return self.item_inside(&local_def, rest);
            } else {
                return Some(local_def);
            }
        }
        None
    }

    /// The module `path` (the crate's name first) of the crate `file` is in: a library and a binary of a package may
    /// share the name.
    pub(super) fn module_seen_from<'a>(&'a self, file: &str, path: &str) -> Option<ResolvedDefinition<'a>> {
        let own = self.reader_index_for_file(file).and_then(|idx| {
            let reader = &self.readers[idx];
            if path == reader.crate_name() {
                return self.crate_root(idx);
            }
            let def = reader.find_definition_by_path(&reader.recorded(path)).filter(|d| DefKind::from(d.kind) == DefKind::Mod)?;
            Some(self.make_resolved_definition(idx, def))
        });
        own.or_else(|| self.find_definition_by_path(path))
    }

    /// Resolves a qualifier path in the lexical and module scope of `file`.
    pub fn resolve_qualifier<'a>(&'a self, file: &str, qual: &str) -> Option<ResolvedDefinition<'a>> {
        if qual.is_empty() {
            return None;
        }

        // `::config` starts at a crate, whatever `config` is in the file.
        if let Some(path) = qual.strip_prefix("::") {
            let (name, rest) = path.split_once("::").map_or((path, None), |(name, rest)| (name, Some(rest)));
            return match (self.crate_at_path_start(file, &format!("::{name}")), rest) {
                (Some(krate), None) => self.crate_root(krate),
                (Some(krate), Some(rest)) => self.item_through_uses(krate, rest).or_else(|| self.find_definition_by_path(path)),
                (None, _) => self.find_definition_by_path(path),
            };
        }

        if qual == "crate" {
            return self.module_seen_from(file, self.crate_name_for_file(file)?);
        }

        if let Some(rest) = qual.strip_prefix("crate::") {
            let cname = self.crate_name_for_file(file)?;
            let found = self.find_definition_by_path(&format!("{cname}::{rest}"));
            return found.or_else(|| self.item_through_uses(self.reader_index_for_file(file)?, rest));
        }

        // Handle `super::` qualifiers by navigating up from the file's module path
        if qual.starts_with("super::") {
            let mod_path = self.module_path_for_file(file)?;
            let mut parts: Vec<&str> = mod_path.split("::").collect();
            let mut cur = qual;
            while let Some(rest) = cur.strip_prefix("super::") {
                if parts.len() > 1 {
                    parts.pop();
                }
                cur = rest;
            }
            let base = parts.join("::");
            let target = if cur.is_empty() { base } else { format!("{base}::{cur}") };
            return self.find_definition_by_path(&target);
        }

        let explicit_self = qual.starts_with("self::");
        let qual_trimmed = if let Some(rest) = qual.strip_prefix("self::") { rest } else { qual };

        let mut segs = qual_trimmed.split("::");
        let first_seg = segs.next().unwrap_or(qual_trimmed);
        let rest_opt = if qual_trimmed.len() > first_seg.len() + 2 { Some(&qual_trimmed[first_seg.len() + 2..]) } else { None };

        let reader_indices = self.reader_indices_for_file(file);
        let crate_idx = self
            .reader_index_from_indices(&reader_indices, file)
            .or_else(|| reader_indices.first().copied().or_else(|| self.candidate_reader_indices_for_file(file).into_iter().next()));
        let mod_path_opt = crate_idx.and_then(|idx| self.module_path_for_reader(idx, file));

        // The crate that the file's crate links under this name: `core_base = { package = "base" }` has another in the index.
        let linked = crate_idx.and_then(|idx| self.linked_crate(idx, first_seg));
        let is_linked = || linked.is_some() || crate_idx.map_or_else(|| self.has_crate(first_seg), |idx| self.sees_crate(idx, first_seg));
        let is_crate = !explicit_self && (matches!(first_seg, "core" | "alloc" | "std") || is_linked());

        // 1. File scope: check definitions and imports declared directly in `file` across matching readers
        let mut seen_globs = std::collections::HashSet::new();
        for &idx in &reader_indices {
            let reader = &self.readers[idx];
            if let Some(fid) = self.target_file_id_for_reader(idx, file) {
                let target_file = reader.get_file(fid);
                // Fast path: check if local item exists with path `<mod_path>::<first_seg>`
                if let Some(ref mod_path) = mod_path_opt {
                    let fast_target = format!("{mod_path}::{first_seg}");
                    if let Some(def) = reader.find_definition_by_path(&reader.recorded(&fast_target)) {
                        // An import of a crate's name hides the crate when it is a module or type (`use config::config;`),
                        // not when it is a macro or function (`use anyhow::anyhow;`).
                        let hides_crate = || self.resolve_file_item(idx, def, None).is_some_and(|d| is_type_or_module(d.kind) && !self.is_crate_root(&d));
                        if def.span().file_id == fid && (!is_crate || hides_crate()) {
                            if let Some(res) = self.resolve_file_item(idx, def, rest_opt) {
                                return Some(res);
                            }
                        }
                    }
                }

                let defs = reader.definitions();
                let file_defs = self.unit_match.defs_in_file_up_to(idx, fid, u32::MAX);
                for def in file_defs.iter().filter_map(|&(_, _, di)| defs.get(di as usize)) {
                    if reader.get_str(def.name_offset()) == first_seg {
                        if is_crate && DefKind::from(def.kind) == DefKind::Use {
                            continue;
                        }
                        if let Some(res) = self.resolve_file_item(idx, def, rest_opt) {
                            return Some(res);
                        }
                    }
                }

                // Glob imports declared in `file`: `use X::*` (and `use super::*`)
                if !is_crate {
                    let cname = reader.crate_name();
                    for &(_, _, di) in file_defs {
                        let Some(def) = defs.get(di as usize) else { continue };
                        if DefKind::from(def.kind) == DefKind::Use {
                            let name = reader.get_str(def.name_offset());
                            let path = reader.get_str(def.path_offset());
                            let is_glob = name == "*" || name == "{{glob}}" || name.starts_with("{{use}}") || path.ends_with("::*");
                            if is_glob {
                                let raw_target = if def.sig_offset() != 0 {
                                    let sig = reader.get_str(def.sig_offset());
                                    sig.strip_suffix("::*").unwrap_or(sig).to_string()
                                } else {
                                    let resolved = self.make_resolved_definition(idx, def);
                                    if let Some(target) = reader.find_definition_at(target_file.as_ref(), resolved.start_line, resolved.start_col) {
                                        target.path.to_string()
                                    } else if let Some(stripped) = path.strip_suffix("::*") {
                                        stripped.to_string()
                                    } else {
                                        String::new()
                                    }
                                };

                                let glob_target = if raw_target == "super" || raw_target.starts_with("super::") {
                                    if let Some(ref mod_path) = mod_path_opt {
                                        let mut parts: Vec<&str> = mod_path.split("::").collect();
                                        let mut cur = raw_target.as_str();
                                        while let Some(rest) = cur.strip_prefix("super::") {
                                            if parts.len() > 1 {
                                                parts.pop();
                                            }
                                            cur = rest;
                                        }
                                        if cur == "super" && parts.len() > 1 {
                                            parts.pop();
                                            parts.join("::")
                                        } else if cur != "super" {
                                            format!("{}::{cur}", parts.join("::"))
                                        } else {
                                            parts.join("::")
                                        }
                                    } else {
                                        raw_target
                                    }
                                } else if let Some(rest) = raw_target.strip_prefix("crate::") {
                                    format!("{cname}::{rest}")
                                } else if raw_target.is_empty() {
                                    raw_target
                                } else {
                                    reader.complete(&raw_target).into_owned()
                                };

                                if !glob_target.is_empty() && seen_globs.insert(glob_target.clone()) {
                                    let probe = format!("{glob_target}::{first_seg}");
                                    if let Some(mut found) = self.glob_export(idx, di, &glob_target, first_seg).or_else(|| self.find_definition_by_path(&probe)) {
                                        if found.kind == DefKind::Use {
                                            let target = self.imported(&found, 0).or_else(|| self.find_indexed_definition_at(found.file, found.start_line, found.start_col));
                                            if let Some(target) = target {
                                                if target.kind != DefKind::Local && target.kind != DefKind::Use {
                                                    found = target;
                                                } else {
                                                    continue;
                                                }
                                            } else {
                                                continue;
                                            }
                                        }
                                        if let Some(rest) = rest_opt {
                                            if let Some(sub) = self.item_inside(&found, rest) {
                                                return Some(sub);
                                            }
                                        } else {
                                            return Some(found);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2. Crate scope: check enclosing module (<module_path>::<qual>) and crate root (<crate>::<qual>)
        if let Some(idx) = crate_idx {
            let cname = self.readers[idx].crate_name();

            if !is_crate {
                // Try enclosing module
                if let Some(ref mod_path) = mod_path_opt {
                    if let Some(def) = self.find_definition_by_path(&format!("{mod_path}::{qual_trimmed}")) {
                        if def.kind != DefKind::Use {
                            return Some(def);
                        }
                    }
                }

                // Try crate root
                if let Some(def) = self.find_definition_by_path(&format!("{cname}::{qual_trimmed}")) {
                    if def.kind != DefKind::Use {
                        return Some(def);
                    }
                }
            }
        }

        // 3. Prelude: standard library prelude 2021/2024 types and traits
        for candidate in prelude_candidate_paths(first_seg) {
            if let Some(cand) = self.find_definition_by_path(candidate) {
                if let Some(rest) = rest_opt {
                    if let Some(sub) = self.find_definition_by_path(&format!("{}::{rest}", cand.path)) {
                        return Some(sub);
                    }
                } else {
                    return Some(cand);
                }
            }
        }

        // 4. External dependencies: the linked crate, else a crate of that name (not sysroot)
        if (linked.is_some() || self.has_crate(first_seg)) && !matches!(first_seg, "core" | "alloc" | "std") {
            let rest = rest_opt?;
            let krate = linked.map_or(first_seg, |idx| self.readers[idx].crate_name());
            let found = self.find_definition_by_path(&format!("{krate}::{rest}")).or_else(|| self.item_through_uses(linked?, rest));
            if found.is_some() {
                return found;
            }
        }

        // 5. Sysroot: check standard library if explicitly requested or unshadowed
        if qual_trimmed.starts_with("core::") || qual_trimmed.starts_with("alloc::") || qual_trimmed.starts_with("std::") || matches!(first_seg, "core" | "alloc" | "std") {
            if let Some(def) = self.find_definition_by_path(qual_trimmed) {
                return Some(def);
            }
        }

        // 6. Fallback: single unique match across workspace readers (reject ambiguous matches)
        let mut matched: Option<ResolvedDefinition<'a>> = None;
        for (i, reader) in self.readers.iter().enumerate() {
            if !qual_trimmed.contains("::") && Some(i) != crate_idx && reader.crate_name() != qual_trimmed {
                continue;
            }
            let is_inaccessible = !reader_indices.contains(&i) && self.target_kinds.get(i).copied().flatten().map(|k| !k.is_lib()).unwrap_or(false);
            if is_inaccessible {
                continue;
            }
            if let Some(def) = reader.find_definition_by_path(qual_trimmed).or_else(|| reader.find_definition_by_path(&reader.recorded(qual_trimmed))) {
                if DefKind::from(def.kind) == DefKind::Use {
                    continue;
                }
                if matched.is_some() {
                    return None;
                }
                matched = Some(self.make_resolved_definition(i, def));
            }
        }
        matched
    }
}
