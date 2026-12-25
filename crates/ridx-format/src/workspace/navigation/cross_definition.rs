/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

/// Whether a definition that starts on `line` can be the one `res` points at. A name alone does
/// not identify the target of a use of an enum variant, which the index holds no definition for:
/// the struct or import of the same name stands in the same file. Nor that of a field of the standard
/// library: `status` of `Output` is no `Command::status`. Such a target with a known line only matches
/// a definition on that line; any other target keeps the match by name.
fn is_on_line_of(res: &ResolvedDefinition<'_>, line: u32) -> bool {
    !matches!(res.kind, DefKind::Variant | DefKind::VariantCtor | DefKind::Field) || res.start_line == 0 || res.start_line == line
}

/// Whether a definition of `kind` can stand for `res` when found by name: macros live in a namespace of their own
/// (`#[proc_macro_derive(Component)]` is no `BundleFieldKind::Component` of the same file).
fn same_namespace(res: &ResolvedDefinition<'_>, kind: DefKind) -> bool {
    (res.kind == DefKind::Macro) == (kind == DefKind::Macro)
}

impl WorkspaceIndex {
    /// Resolves a cross-crate definition target with compilation-unit and path/signature awareness.
    pub(super) fn find_cross_definition<'a>(&'a self, referrer_idx: usize, res: &ResolvedDefinition<'a>) -> Option<ResolvedDefinition<'a>> {
        let target_path = res.path;
        let extern_alias = target_path.split("::").next().unwrap_or(target_path);
        // The crate itself, and no item of it: one named like the crate has the crate's name in front (`config::config`).
        if res.kind == DefKind::Mod && target_path == extern_alias && self.has_crate(target_path) {
            let of_unit = res.unit_key.and_then(|unit| self.readers_for_unit_fast(unit).first().copied());
            return of_unit.or_else(|| self.linked_crate(referrer_idx, target_path)).and_then(|idx| self.crate_root(idx));
        }

        // 1. The unit it names. A target behind features names a build of the library that only it has, and no shard is of
        // that: the build its record names stands for it (as in `matches_unit`).
        let linked = self.reader_extern_units.get(referrer_idx).and_then(|m| m.get(extern_alias)).map(String::as_str);
        let target_unit = res.unit_key.filter(|unit| linked.is_none() || !self.readers_for_unit_fast(unit).is_empty()).or(linked);

        // 2. Identify candidate readers: either matching the exact target unit key,
        // or matching extern_alias among referrer's direct dependencies
        let mut candidate_readers = Vec::new();
        if let Some(target_uk) = target_unit {
            for &j in self.readers_for_unit_fast(target_uk).iter() {
                candidate_readers.push((j, &self.readers[j]));
            }
        } else if let Some(deps) = self.reader_dependencies.get(referrer_idx) {
            for dep_uk in deps {
                for &j in self.readers_for_unit_fast(dep_uk).iter() {
                    let r = &self.readers[j];
                    if (r.crate_name() == extern_alias || target_path.starts_with(&format!("{}::", r.crate_name()))) && !candidate_readers.iter().any(|&(idx, _)| idx == j) {
                        candidate_readers.push((j, r));
                    }
                }
            }
            candidate_readers.sort_by_key(|&(j, _)| j);
        }

        if !candidate_readers.is_empty() {
            let mut resolved_candidates = Vec::new();
            for &(j, r) in &candidate_readers {
                let at = |path: &str| r.definition_like(path, res.kind, res.start_line);
                let mut cand_def = at(target_path);
                if cand_def.is_none() && target_path.starts_with(&format!("{extern_alias}::")) {
                    let sub = &target_path[extern_alias.len() + 2..];
                    let mapped_path = format!("{}::{sub}", r.crate_name());
                    cand_def = at(&mapped_path);
                }
                // `<one::Limit as one::Wide>::width`, which its crate has without the name of the crate. By its place it is any item that the
                // call of a macro made.
                if cand_def.is_none() && target_path.contains('<') {
                    cand_def = at(&r.recorded(target_path));
                }
                if cand_def.is_none() && res.file != "external" && !res.file.is_empty() {
                    let file_id_opt = (0..r.header().files_count).find(|&fid| {
                        let f_name = r.get_file(fid);
                        f_name == res.file || res.file.ends_with(f_name) || f_name.ends_with(res.file)
                    });
                    if let Some(fid) = file_id_opt {
                        cand_def = r
                            .definitions()
                            .iter()
                            .find(|d| {
                                d.span().file_id() == fid
                                    && r.get_str(d.name_offset()) == res.name
                                    && res.start_line != 0
                                    && d.span().start_line() == res.start_line
                                    && same_namespace(res, DefKind::from(d.kind))
                            })
                            .or_else(|| {
                                r.definitions().iter().find(|d| {
                                    d.span().file_id() == fid
                                        && r.get_str(d.name_offset()) == res.name
                                        && is_on_line_of(res, d.span().start_line())
                                        && same_namespace(res, DefKind::from(d.kind))
                                })
                            });
                    }
                }
                if cand_def.is_none() && (res.file == "external" || res.file.is_empty() || res.start_line == 0) && target_path.starts_with(&format!("{extern_alias}::")) {
                    let own = r.from_root(&target_path[extern_alias.len() + 2..]);
                    cand_def = at(&own).filter(|d| DefKind::from(d.kind) != DefKind::Use);
                }
                if let Some(def) = cand_def {
                    let def_span = def.span();
                    let file = r.get_file(def_span.file_id());
                    resolved_candidates.push(ResolvedDefinition {
                        name: r.get_str(def.name_offset()),
                        path: r.get_str(def.path_offset()),
                        kind: DefKind::from(def.kind),
                        signature: (def.sig_offset() != 0).then(|| r.get_str(def.sig_offset())),

                        file,
                        start_line: def_span.start_line(),
                        start_col: def_span.start_col(),
                        end_line: def_span.end_line(),
                        end_col: def_span.end_col(),
                        is_macro_expansion: def.is_macro_expansion(),
                        is_reexport: def.is_reexport(),
                        source_root: if self.reader_is_dependency.get(j).copied().unwrap_or(false) {
                            self.source_roots.get(j).and_then(|r| r.as_deref())
                        } else {
                            self.source_roots.get(j).and_then(|r| r.as_deref()).or(self.workspace_root.as_deref())
                        },
                        unit_key: self.unit_keys.get(j).and_then(|u| u.as_deref()),
                        reader_idx: Some(j),
                    });
                }
            }

            if resolved_candidates.len() == 1 {
                return Some(resolved_candidates.remove(0));
            } else if resolved_candidates.len() > 1 {
                for cand in &resolved_candidates {
                    let line_matches = res.start_line != 0 && cand.start_line == res.start_line;
                    let file_matches = res.file != "external"
                        && !res.file.is_empty()
                        && (cand.file == res.file
                            || res.file.ends_with(cand.file)
                            || cand.file.ends_with(res.file)
                            || res.file.ends_with(&*cand.resolved_path().to_string_lossy())
                            || cand.resolved_path().to_string_lossy().ends_with(res.file));
                    if line_matches && file_matches {
                        return Some(cand.clone());
                    }
                }
                for cand in &resolved_candidates {
                    if res.start_line != 0 && cand.start_line == res.start_line {
                        return Some(cand.clone());
                    }
                }
                return Some(resolved_candidates.remove(0));
            }
        }

        // 3. Fallback when referrer has no dependency metadata: search all readers matching target_crate
        let target_crate = target_path.split("::").next().unwrap_or("");
        let mut candidates = Vec::new();
        // Another crate uses the library, and never its unit tests.
        let mut of_crate = self.readers_for_crate_fast(target_crate).into_owned();
        of_crate.sort_by_key(|&j| !self.target_kinds.get(j).copied().flatten().is_none_or(|kind| kind.is_lib()));
        for j in of_crate {
            let r = &self.readers[j];
            let at = |path: &str| r.definition_like(path, res.kind, res.start_line);
            let def_opt = at(target_path).or_else(|| {
                let own = r.recorded(target_path);
                let d = at(&own)?;
                (DefKind::from(d.kind) != DefKind::Use
                    && (res.start_line == 0 || is_on_line_of(res, d.span().start_line()))
                    && (res.file == "external" || res.file.is_empty() || res.start_line == 0 || !r.has_multiple_definitions_at_path(&own)))
                .then_some(d)
            });
            if let Some(def) = def_opt {
                let def_span = def.span();
                let def_path = r.get_str(def.path_offset());
                let full_path = if !item_path::is_full(def_path, r.crate_name()) && item_path::is_full(target_path, r.crate_name()) { target_path } else { def_path };
                candidates.push(ResolvedDefinition {
                    name: r.get_str(def.name_offset()),
                    path: full_path,
                    kind: DefKind::from(def.kind),
                    signature: (def.sig_offset() != 0).then(|| r.get_str(def.sig_offset())),

                    file: r.get_file(def_span.file_id()),
                    start_line: def_span.start_line(),
                    start_col: def_span.start_col(),
                    end_line: def_span.end_line(),
                    end_col: def_span.end_col(),
                    is_macro_expansion: def.is_macro_expansion(),
                    is_reexport: def.is_reexport(),
                    source_root: if self.reader_is_dependency.get(j).copied().unwrap_or(false) {
                        self.source_roots.get(j).and_then(|r| r.as_deref())
                    } else {
                        self.source_roots.get(j).and_then(|r| r.as_deref()).or(self.workspace_root.as_deref())
                    },
                    unit_key: self.unit_keys.get(j).and_then(|u| u.as_deref()),
                    reader_idx: Some(j),
                });
            }
        }

        if candidates.is_empty() && res.file != "external" && !res.file.is_empty() {
            let target_p = Path::new(res.file);
            let fallback_indices: std::borrow::Cow<'_, [usize]> = if let Some(target_uk) = target_unit {
                self.readers_for_unit_fast(target_uk)
            } else if !target_crate.is_empty() {
                self.readers_for_crate_fast(target_crate)
            } else {
                std::borrow::Cow::Owned((0..self.readers.len()).collect())
            };
            for &j in fallback_indices.iter() {
                let r = &self.readers[j];
                let file_id_opt = (0..r.header().files_count).find(|&fid| {
                    let f_name = r.get_file(fid);
                    if target_p.is_absolute() {
                        let cand_p = if let Some(root) = self.source_roots.get(j).and_then(|s| s.as_deref()).or(self.workspace_root.as_deref()) {
                            crate::format::join_resolving_overlap(root, Path::new(f_name))
                        } else {
                            PathBuf::from(f_name)
                        };
                        cand_p == target_p || target_p.ends_with(f_name)
                    } else {
                        f_name == res.file || f_name.ends_with(res.file)
                    }
                });
                if let Some(fid) = file_id_opt {
                    for def in r.definitions() {
                        let d_span = def.span();
                        if d_span.file_id() == fid {
                            let d_name = r.get_str(def.name_offset());
                            if d_name == res.name && is_on_line_of(res, d_span.start_line()) && same_namespace(res, DefKind::from(def.kind)) {
                                candidates.push(ResolvedDefinition {
                                    name: d_name,
                                    path: r.get_str(def.path_offset()),
                                    kind: DefKind::from(def.kind),
                                    signature: (def.sig_offset() != 0).then(|| r.get_str(def.sig_offset())),
                                    file: r.get_file(fid),
                                    start_line: d_span.start_line(),
                                    start_col: d_span.start_col(),
                                    end_line: d_span.end_line(),
                                    end_col: d_span.end_col(),
                                    is_macro_expansion: def.is_macro_expansion(),
                                    is_reexport: def.is_reexport(),
                                    source_root: if self.reader_is_dependency.get(j).copied().unwrap_or(false) {
                                        self.source_roots.get(j).and_then(|s| s.as_deref())
                                    } else {
                                        self.source_roots.get(j).and_then(|s| s.as_deref()).or(self.workspace_root.as_deref())
                                    },
                                    unit_key: self.unit_keys.get(j).and_then(|u| u.as_deref()),
                                    reader_idx: Some(j),
                                });
                            }
                        }
                    }
                }
            }
        }

        if candidates.is_empty() {
            return None;
        }
        if candidates.len() == 1 {
            return Some(candidates.remove(0));
        }

        // 4. Disambiguate among multiple candidates:
        // Match by start_line and/or file if available from the reference
        let mut best_candidate = None;
        for c_def in &candidates {
            let line_matches = res.start_line != 0 && c_def.start_line == res.start_line;
            let file_matches = res.file != "external"
                && !res.file.is_empty()
                && (c_def.file == res.file
                    || res.file.ends_with(c_def.file)
                    || c_def.file.ends_with(res.file)
                    || res.file.ends_with(&*c_def.resolved_path().to_string_lossy())
                    || c_def.resolved_path().to_string_lossy().ends_with(res.file));
            if line_matches && file_matches {
                return Some(c_def.clone());
            }
            if (line_matches || file_matches) && best_candidate.is_none() {
                best_candidate = Some(c_def.clone());
            }
        }

        if let Some(cand) = best_candidate {
            return Some(cand);
        }

        // Ambiguous candidates with no exact unit or file/line match: do not guess!
        None
    }

    /// Collects any known re-export alias paths for a symbol within the workspace.
    pub fn collect_reexport_aliases(&self, target_path: &str) -> Vec<String> {
        if !target_path.contains("::") || target_path.starts_with('<') || target_path.contains("<impl ") {
            return Vec::new();
        }
        let mut aliases = Vec::new();
        let target_name = target_path.rsplit("::").next().unwrap_or(target_path);

        for (i, r) in self.readers.iter().enumerate() {
            if self.is_reader_external(i) {
                continue;
            }
            let crate_name = r.crate_name();
            let mut matches_crate = item_path::is_full(target_path, crate_name);
            if !matches_crate {
                if let Some(def) = r.find_definition_by_path(target_path) {
                    if r.get_str(def.name_offset()) == target_name {
                        matches_crate = true;
                    }
                }
            }
            if !matches_crate {
                continue;
            }

            // 1. Root re-export candidate: `<crate_name>::<target_name>`
            let root_export = format!("{crate_name}::{target_name}");
            if root_export != target_path && !aliases.contains(&root_export) {
                aliases.push(root_export);
            }
        }
        aliases.sort();
        aliases.dedup();
        aliases
    }

    /// Checks whether there are references to a re-export of `target_path` that are
    /// not included in `found_refs`.
    pub fn has_unmerged_reexport_references(&self, target_path: &str, found_refs: &[WorkspaceReference<'_>]) -> bool {
        let aliases = self.collect_reexport_aliases(target_path);
        if aliases.is_empty() {
            return false;
        }
        let target_def = self.find_definition_by_path(target_path);
        if let Some(ref def) = target_def {
            if matches!(def.kind, DefKind::AssocFn | DefKind::AssocConst | DefKind::AssocTy | DefKind::Field | DefKind::Variant | DefKind::VariantCtor | DefKind::Local) {
                return false;
            }
        }
        for alias in &aliases {
            for (i, r) in self.readers.iter().enumerate() {
                if self.is_reader_external(i) {
                    continue;
                }
                for aref in r.find_references(alias) {
                    if let Some(ref def) = target_def {
                        if DefKind::from(aref.kind) != def.kind {
                            continue;
                        }
                        if def.start_line > 0 && aref.target_line() > 0 && aref.target_line() != def.start_line {
                            continue;
                        }
                        if aref.target_file_offset() != 0 && !def.file.is_empty() {
                            let rf = r.get_str(aref.target_file_offset());
                            if !rf.is_empty() && rf != def.file && !rf.ends_with(def.file) && !def.file.ends_with(rf) {
                                continue;
                            }
                        }
                    }
                    let span = aref.span();
                    let file = r.get_file(span.file_id());
                    let merged = found_refs.iter().any(|fr| fr.file == file && fr.span.start_line() == span.start_line() && fr.span.start_col() == span.start_col());
                    if !merged {
                        return true;
                    }
                }
            }
        }
        false
    }
}
