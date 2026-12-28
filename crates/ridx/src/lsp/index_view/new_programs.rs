/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Programs that the index does not have and that compile a file of others, as a new test with `mod common;`. What `crate::setup` in that file is for such a
//! program no index tells, so it cannot get another name for the others alone.

use super::alternatives::{now, In};
use super::found::starts;
use super::givers::place_in;
use super::moved_modules::{Lines, Names};
use super::typed::{file_of, is_item, name_of, Texts};
use super::uses::is_external;
use super::{byte_at, byte_of_place, edited, Asked, IndexView, World};
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::navigation::live_db_for;
use ridx_format::{canonicalize_cached, raw_names, WorkspaceIndex};
use ridx_syntax::SyntaxKind as K;
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

impl IndexView {
    /// Refuses the rename with the edits `answer` when it changes in such a file what the program has something else for, or what the program declares and such a
    /// file names.
    pub(super) fn check_new_programs(&mut self, msg: &Value, answer: &Value, world: &mut World<'_>) -> LspResult<()> {
        let Some(ws) = world.mr.find_workspace_for_path(Path::new(&Asked::of(msg).file)) else { return Ok(()) };
        let roots = self.new_roots(ws, world);
        let mut edits = HashSet::new();
        starts(answer, "", &mut edits);
        if roots.is_empty() {
            return Ok(());
        }
        let mut names: BTreeSet<String> = BTreeSet::new();
        for (file, at) in &edits {
            let text = now(file, world);
            names.extend(raw_names::token_at(&text, byte_at(&text, *at)).map(|name| raw_names::of_token(&text[name]).to_string()));
        }
        for (root, name) in roots.iter().flat_map(|root| names.iter().map(move |name| (root, name))) {
            let files = self.files_of(ws, root, world);
            let (known, own): (Vec<&String>, Vec<&String>) = files.iter().partition(|file| ws.compiled_hash(file).is_some());
            let is_renamed = |file: &str, at| edits.contains(&(file.to_string(), at));
            if known.is_empty() || !edits.iter().any(|(file, _)| files.contains(file)) {
                continue;
            }
            let texts_of: Vec<(&String, String)> = known.iter().chain(&own).map(|file| (*file, now(file, world))).collect();
            let open = edited(world.mr, world.ov);
            let texts = Texts { ws, now: world.ov, files: &open };
            // Each name with the modules between the root and what it stands for, when the text tells them.
            let items = |file: &str, text: &str| -> Vec<(In, Option<Vec<String>>)> {
                let having: Vec<usize> = ws.resolved_reader_file_ids(file).into_iter().map(|(unit, _)| unit).collect();
                let of_others = |at: usize| match texts.item_there((file, text, at), true)? {
                    // Those that a program declares outside of the files that both have.
                    Ok(def) => {
                        let is_own = def.reader_idx.is_some_and(|unit| having.iter().any(|&other| ws.are_of_one_crate(unit, other)));
                        let is_apart = is_item(def.kind) && is_own && !files.contains(&file_of(&def));
                        (is_apart && !is_external(ws, &Ok(def))).then(|| modules_before(text, at))
                    }
                    Err(place) => {
                        let is_of_root = canonicalize_cached(&place.file) == canonicalize_cached(root);
                        let is_own = having.is_empty() && is_item(texts.new_at(place.clone()).kind);
                        is_own.then(|| texts.text_now(&name_of(&place.file)).filter(|_| is_of_root).map(|text| modules_around(&text, byte_of_place(&text, &place))))
                    }
                };
                raw_names::places(text, name).filter_map(|place| Some(((file.to_string(), place_in(text, place.start)), of_others(place.start)?))).collect()
            };
            let all: Vec<(In, Option<Vec<String>>)> = texts_of.iter().flat_map(|(file, text)| items(file, text)).collect();
            let (of_program, in_common): (Vec<_>, Vec<_>) = all.into_iter().partition(|((file, _), _)| own.contains(&file));
            // `crate::setup` is the one in the root, and none of a module there.
            let can_be = |one: &Option<Vec<String>>, other: &Option<Vec<String>>| one.as_ref().zip(other.as_ref()).is_none_or(|(one, other)| one == other);
            let is_changed =
                |((file, at), path): &(In, Option<Vec<String>>)| is_renamed(file, *at) || of_program.iter().any(|((file, at), own)| can_be(path, own) && is_renamed(file, *at));
            if let Some(((file, at), _)) = in_common.iter().find(|name| is_changed(name)) {
                let root = name_of(root);
                return Err(LspError::request_failed(format!(
                    "Cannot rename `{name}`: {root} compiles {file} too, and has no index that tells what the one in line {} is there",
                    at.0 + 1
                )));
            }
        }
        Ok(())
    }

    /// The roots of programs that the index does not have, on disk and open.
    pub(super) fn new_roots(&mut self, ws: &WorkspaceIndex, world: &mut World<'_>) -> BTreeSet<PathBuf> {
        let mut roots = self.sources.changed(ws, world.conv).targets.clone();
        let live = live_db_for(ws);
        let mut live = live.lock().unwrap_or_else(|e| e.into_inner());
        let open = world.ov.open_file_paths().into_iter().filter(|file| ws.compiled_hash(file).is_none() && live.is_root_of_target(ws, file, Some(world.ov)));
        roots.extend(open.map(PathBuf::from));
        roots
    }

    /// The files that the program with the root `root` compiles, by the texts of now.
    fn files_of(&self, ws: &WorkspaceIndex, root: &Path, world: &World<'_>) -> BTreeSet<String> {
        let (lines, names) = (Lines::of_root(root), Names::new(ws, world));
        let mut files = BTreeSet::from([names.of(root)]);
        self.each_line_now(ws, &lines, world, |line| _ = files.insert(names.of(&line.to)));
        files
    }
}

/// The modules between the root and the last name of a path: `one` of `crate::one::name`, whose last name is at the byte `at`. `None` for another path.
fn modules_before(text: &str, at: usize) -> Option<Vec<String>> {
    let (mut before, mut modules) = (text[..at].trim_end(), Vec::new());
    while let Some(path) = before.strip_suffix("::").map(str::trim_end) {
        let name = path.rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().filter(|name| !name.is_empty())?;
        if name == "crate" {
            modules.reverse();
            return Some(modules);
        }
        modules.push(name.to_string());
        let rest = &path[..path.len() - name.len()];
        before = rest.strip_suffix("r#").unwrap_or(rest).trim_end();
    }
    None
}

/// The modules with braces that are around the item whose name is at the byte `at`.
fn modules_around(text: &str, at: usize) -> Vec<String> {
    let tree = ridx_syntax::parse(text);
    let names = tree.ancestors(tree.covering(at)).filter(|&node| tree.kind(node) == K::Module).filter_map(|module| tree.child(module, K::Name));
    let mut modules: Vec<String> = names.filter(|&name| !tree.range(name).contains(&at)).map(|name| raw_names::of_token(tree.text(name)).to_string()).collect();
    modules.reverse();
    modules
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modules_of_an_item() {
        let text = "fn own() { crate::one::r#mod::name(); crate :: name(); super::name(); name(); a::crate_::name() }";
        let all: Vec<_> = raw_names::places(text, "name").map(|place| modules_before(text, place.start)).collect();
        assert_eq!(all, [Some(vec!["one".to_string(), "mod".to_string()]), Some(vec![]), None, None, None]);
        let text = "mod one { mod two { fn name() {} } } fn name() {} mod name { fn name() {} }";
        let all: Vec<_> = raw_names::places(text, "name").map(|place| modules_around(text, place.start).join("::")).collect();
        assert_eq!(all, ["one::two", "", "", "name"]);
    }
}
