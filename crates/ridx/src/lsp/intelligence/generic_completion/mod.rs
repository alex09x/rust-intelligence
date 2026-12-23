/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Generic parameter bounds resolution for `T::` completion.
//!
//! Resolves generic parameters in scope (from enclosing functions, impl blocks, or traits)
//! to candidate owners based on their declared trait bounds and associated types.

pub mod parse;
pub mod scan;
pub mod types;

pub use parse::*;
pub use scan::*;
pub use types::*;

use crate::lsp::intelligence::owner_completion::{base_trait_path, push_unique};
use crate::lsp::intelligence::self_completion::{collect_trait_and_supertraits, path_written_in};
use ridx_format::reader::ResolvedDefinition;
use ridx_format::{DefKind, WorkspaceIndex};
use std::collections::HashSet;

/// Resolves owner candidates for `T::` (or `T::Assoc::`) where `T` is a generic parameter in scope.
pub fn resolve_generic_param_owners(
    ws: &WorkspaceIndex,
    file: &str,
    line_1based: u32,
    line_slice: &str,
    overlay_text: Option<&str>,
    is_dirty: bool,
    qual: &str,
) -> Option<Vec<String>> {
    let mut segs = qual.split("::");
    let first_seg = segs.next()?;

    // Fast path: try resolving generic parameter from index driver data (no disk I/O, no lexical parse)
    let param_bounds_opt: Option<Vec<String>> = if !is_dirty {
        let col = (line_slice.chars().count() + 1) as u32;
        ws.find_type_param_in_scope(file, first_seg, line_1based, col).map(|def| indexed_bounds(ws, &def, ""))
    } else {
        None
    };

    let bounds = if let Some(bounds) = param_bounds_opt {
        bounds
    } else {
        // Fallback: lexical scope parser (used for active overlay edits or unindexed files)
        let scopes = crate::lsp::intelligence::scope_cache::get_or_parse_file_scopes(file, overlay_text)?;
        let cursor_byte = scopes.cursor_byte(line_1based, line_slice);
        let generics = scopes.find_generic_params_in_scope(cursor_byte);
        if generics.is_empty() {
            return None;
        }
        let param = generics.iter().find(|p| p.name == first_seg)?;
        param.bounds.iter().map(|bound| path_written_in(ws, file, bound)).collect()
    };

    if bounds.is_empty() {
        return None;
    }

    let mut owners = Vec::new();
    let mut seen = HashSet::new();

    let remaining_segs: Vec<&str> = segs.collect();
    if remaining_segs.is_empty() {
        // Simple case: `T::` -> candidates are the trait bounds on `T`
        for bound in &bounds {
            collect_trait_and_supertraits(ws, bound, &mut owners, &mut seen, 0);
        }
    } else {
        // Multi-segment case: `T::Assoc::...`
        let mut cur_traits = bounds;
        for seg in remaining_segs {
            let mut next_traits = Vec::new();
            for path in &cur_traits {
                for def in ws.find_definitions_by_owner_for_file(file, base_trait_path(path)) {
                    if def.name == seg && def.kind == DefKind::AssocTy {
                        // Inspect associated type bound: driver data signature/owners first,
                        // fallback to scope_cache parser only if missing
                        let mut assoc_bounds = indexed_bounds(ws, &def, path);
                        if assoc_bounds.is_empty() {
                            let written = crate::lsp::intelligence::scope_cache::get_or_resolve_assoc_bounds(def.file, def.start_line);
                            assoc_bounds = written.iter().map(|bound| path_written_in(ws, def.file, bound)).collect();
                        }
                        assoc_bounds.into_iter().for_each(|bound| push_unique(&mut next_traits, bound));
                    }
                }
            }
            cur_traits = next_traits;
            if cur_traits.is_empty() {
                break;
            }
        }

        for path in &cur_traits {
            collect_trait_and_supertraits(ws, path, &mut owners, &mut seen, 0);
        }
    }

    if owners.is_empty() {
        None
    } else {
        Some(owners)
    }
}

/// The complete paths of the bounds the index has for `def`, a type parameter or an associated type of `owner`.
fn indexed_bounds(ws: &WorkspaceIndex, def: &ResolvedDefinition<'_>, owner: &str) -> Vec<String> {
    let mut bounds = Vec::new();
    for bound in def.signature.unwrap_or_default().split('+') {
        push_unique(&mut bounds, ws.complete_type(def.reader_idx, bound.trim()).into_owned());
    }
    if bounds.is_empty() {
        ws.find_owners_of_definition(def).into_iter().filter(|path| path != owner).for_each(|path| push_unique(&mut bounds, path));
    }
    bounds
}

#[cfg(test)]
mod tests;
