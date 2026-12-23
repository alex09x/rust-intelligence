/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! rust-analyzer's `Replace qualified path with use`: on `std::fs::read_to_string(f)` it imports the path and writes
//! every occurrence of it in the module by its last segment. The cursor picks the path: its segment and the ones before
//! it (`fs` in `std::fs::read_to_string` imports `std::fs`), the whole path from its first segment.
//!
//! The module is the file's own or the inline one around the cursor (`mod tests { … }`): a `use` brings a name into its
//! module only, and the same words can lead elsewhere in another one (`config` is a crate here, and a module of this
//! crate where a `use` brings it in).
//!
//! Offered only where the result surely compiles: the path starts at a crate root (`std`, `core`, `alloc`, `crate`, a
//! dependency) or at a module that the module has by its name (`shapes::area` below `mod shapes;`), names no associated
//! item (no segment before the last is a type), carries no generic arguments and is no macro; the name it brings in is
//! not already used unqualified in the module, nor imported from elsewhere.

use super::action_parse::{line_starts_of, mask_comments_and_strings, utf16_pos_to_byte};
use super::action_raw_string::build_multi_edits_workspace_edit;
use crate::live::NameTarget;
use crate::lsp::intelligence::completion_edits::in_use_item;
use crate::lsp::intelligence::use_place::UsePlace;
use crate::lsp::intelligence::{auto_import, completion_import, use_tree};
use crate::lsp::navigation::live_db_for;
use crate::lsp::protocol::uri_to_path;
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, WorkspaceIndex};
use serde_json::{json, Value};
use std::ops::Range;

/// Which of the places (bytes of the document) where a name starts a path mean by it what a `use` would.
type CratesAt<'a> = dyn Fn(&str, &[usize]) -> Vec<bool> + 'a;

/// The `Replace qualified path with use` action at the cursor of an empty `range`, with its edit.
pub fn qualified_use_action(doc: &str, uri: &str, range: &Value, doc_version: Option<i32>, ws: &WorkspaceIndex, overlays: &OverlayManager) -> Option<Value> {
    if range["start"] != range["end"] {
        return None;
    }
    let (line0, col) = (range["start"]["line"].as_u64()? as u32, range["start"]["character"].as_u64()? as u32);
    let file = uri_to_path(uri);
    let edits = qualified_use_edits(doc, line0, col, &|first, places| crates_at(ws, overlays, &file, first, places))?;
    Some(json!({
        "title": "Replace qualified path with use",
        "kind": "refactor.rewrite",
        "edit": build_multi_edits_workspace_edit(uri, edits, doc_version)
    }))
}

/// Whether `first`, which starts a path at each of `places` of `file`, is there what it is at the start of a `use` in the
/// module of these places: a module that this one declares or imports, or else a crate.
fn crates_at(ws: &WorkspaceIndex, overlays: &OverlayManager, file: &str, first: &str, places: &[usize]) -> Vec<bool> {
    if first == "crate" {
        return vec![true; places.len()];
    }
    let bytes: Vec<u32> = places.iter().map(|&at| at as u32).collect();
    let live = live_db_for(ws);
    let mut db = live.lock().unwrap_or_else(|e| e.into_inner());
    let named = db.name_targets(ws, file, &bytes, Some(overlays)).unwrap_or_else(|| vec![None; places.len()]);
    let in_module = bytes.first().and_then(|&at| db.use_start(ws, file, at, first, Some(overlays)));
    drop(db);
    let of_std = matches!(first, "std" | "core" | "alloc");
    let is_linked = of_std || ws.crate_at_path_start(file, &format!("::{first}")).is_some();
    let is_crate = |target: &NameTarget| target.indexed.and_then(|(i, def)| ws.definition_by_number(i, def)).is_some_and(|d| ws.is_crate_root(&d));
    // Inside a macro call names are not resolved: there the spelling decides.
    let is_spelled_so =
        || in_module.is_some() || if of_std { ws.resolve_qualifier(file, first).is_none_or(|d| ws.is_crate_root(&d)) } else { ws.crate_at_path_start(file, first).is_some() };
    let is_the_same = |name: &Option<NameTarget>| match (name, &in_module) {
        (Some(name), Some(module)) => name == module,
        (Some(name), None) => is_linked && is_crate(name),
        (None, _) => is_spelled_so(),
    };
    named.iter().map(is_the_same).collect()
}

/// The text edits of the assist at the UTF-16 cursor `line0:col`.
pub(crate) fn qualified_use_edits(doc: &str, line0: u32, col: u32, crates_at: &CratesAt<'_>) -> Option<Vec<Value>> {
    let starts = line_starts_of(doc);
    let cursor = utf16_pos_to_byte(doc, &starts, line0, col)?;
    let masked = mask_comments_and_strings(doc);
    let (start, path) = path_at(&masked, cursor)?;
    // An associated item (`Type::new`, `Ordering::Less`) is no import target, nor a path through generics.
    if in_use_item(&masked, cursor) || path[..path.len() - 1].iter().any(|s| s.starts_with(|c: char| c.is_ascii_uppercase())) {
        return None;
    }
    let text = path.join("::");
    let name = path.last()?.as_str();
    let modules = completion_import::inline_mod_ranges(&masked);
    let module_of = |at: usize| use_tree::level_in(&modules, masked.len(), at);
    let last_names = occurrences(&masked, &path);
    let module = module_of(start);
    // In a block with a `use` of its own that brings in the name, the name alone would mean that.
    let elsewhere: Vec<_> = use_tree::imports_in_braces(&masked, name).into_iter().filter(|(path, _)| path.trim_start_matches("::") != text).collect();
    let stays = |at: usize| module_of(at) != module || elsewhere.iter().any(|(_, block)| block.contains(&at));
    let mut places: Vec<usize> = last_names.iter().map(|&(at, _)| at).filter(|&at| !stays(at)).collect();
    let mut is_crate = crates_at(&path[0], &places).into_iter();
    places.retain(|_| is_crate.next().unwrap_or(false));
    let ours: Vec<Range<usize>> = last_names.into_iter().filter(|(at, _)| places.contains(at)).map(|(at, name)| at..name.start).collect();
    if !places.contains(&start) || name_in_use(&masked, name, &ours, &|at| sees_imports_of(&masked, module, module_of(at), name)) {
        return None;
    }
    let mut edits: Vec<Value> =
        ours.iter().map(|before| json!({ "range": { "start": pos(doc, &starts, before.start), "end": pos(doc, &starts, before.end) }, "newText": "" })).collect();
    let imports: Vec<_> = use_tree::level_uses(&masked, module).iter().flat_map(|(_, tree)| use_tree::use_leaves(tree)).filter(|leaf| leaf.name.as_deref() == Some(name)).collect();
    // Already imported under this very path: only the occurrences are rewritten.
    if imports.is_empty() {
        if auto_import::is_prelude_symbol(&text) {
            return None;
        }
        edits.insert(0, UsePlace::at(doc, start)?.edit(&text));
    } else if imports.iter().any(|leaf| leaf.path.trim_start_matches("::") != text) {
        return None;
    }
    Some(edits)
}

/// The path under the cursor that the assist imports, with the byte it starts at: its names, as the index spells them,
/// through the cursor's one, or all of them when the cursor is on the first. `None` unless at least two remain.
fn path_at(masked: &str, cursor: usize) -> Option<(usize, Vec<String>)> {
    let named = |token: &Range<usize>| raw_names::of_token(&masked[token.clone()]).to_string();
    let token = raw_names::token_at(masked, cursor.min(masked.len()))?;
    // Walk back over `seg::` to the path's start, then forward over `::seg` to its end.
    let mut start = token.start;
    let mut names = vec![named(&token)];
    while let Some(before) = masked[..start].strip_suffix("::") {
        let segment = raw_names::token_at(before, before.len())?; // None: `::seg` from the crate root or after generics
        names.insert(0, named(&segment));
        start = segment.start;
    }
    if masked[..start].ends_with(['>', '.']) {
        return None;
    }
    let mut end = token.end;
    let at_first = names.len() == 1;
    while let Some(segment) = next_name(masked, end) {
        if at_first {
            names.push(named(&segment));
        }
        end = segment.end;
    }
    // A macro path, or one carrying generic arguments: not offered.
    if masked[end..].starts_with("::<") || masked[end..].trim_start().starts_with('!') {
        return None;
    }
    (names.len() >= 2).then_some((start, names))
}

/// The place of the name after the `::` at the byte `end`.
fn next_name(masked: &str, end: usize) -> Option<Range<usize>> {
    let at = end + masked[end..].strip_prefix("::").map(|_| "::".len())?;
    raw_names::token_at(masked, at).filter(|name| name.start == at)
}

/// Where `path` is written as a whole path (not the tail of a longer one) outside `use` items: the byte it starts at, and
/// the place of its last name.
fn occurrences(masked: &str, path: &[String]) -> Vec<(usize, Range<usize>)> {
    let Some((first, rest)) = path.split_first() else { return Vec::new() };
    let whole = |first: Range<usize>| {
        let last = rest.iter().try_fold(first.clone(), |before, name| next_name(masked, before.end).filter(|next| raw_names::is_token_of(&masked[next.clone()], name)))?;
        let is_whole = !masked[..first.start].ends_with("::") && !masked[last.end..].starts_with("::<") && !in_use_item(masked, first.start);
        is_whole.then_some((first.start, last))
    };
    raw_names::places(masked, first).filter_map(whole).collect()
}

/// Whether what a `use` brings into `module` as `name` is what the name means in the module `other`: the same one, or one
/// inside it that imports everything of its parent and nothing else under this name.
fn sees_imports_of(masked: &str, module: (usize, usize), other: (usize, usize), name: &str) -> bool {
    let is_inside = module.0 < other.0 && other.1 <= module.1;
    other == module || (is_inside && use_tree::level_globs_super(masked, other) && !use_tree::level_imports(masked, other, name))
}

/// Whether `name` already means something unqualified (a binding, an item) where `sees_it` says that the new import would
/// be seen: importing it would clash or change what an existing reference names. The `use` items are looked at apart, and
/// so are `ours`, the parts of the paths before their last name.
fn name_in_use(masked: &str, name: &str, ours: &[Range<usize>], sees_it: &dyn Fn(usize) -> bool) -> bool {
    raw_names::places(masked, name).any(|place| {
        let (at, before) = (place.start, &masked[..place.start]);
        let is_alone = !before.ends_with('.') && !before.ends_with("::") && !ours.iter().any(|path| path.start <= at && at <= path.end);
        is_alone && sees_it(at) && !in_use_item(masked, at)
    })
}

fn pos(doc: &str, starts: &[usize], byte: usize) -> Value {
    let line = starts.partition_point(|&s| s <= byte) - 1;
    let character: usize = doc[starts[line]..byte].encode_utf16().count();
    json!({ "line": line, "character": character })
}

#[cfg(test)]
#[path = "action_qualified_use_tests.rs"]
mod tests;
