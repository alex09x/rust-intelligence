/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which files have a name in code that a `#[cfg(…)]` leaves out: a part of a file that the index has, or a whole module for another platform,
//! which it does not have.

use super::closed::{id_of, root_of, Changed, IndexId, Sources, FRESH, WORKSPACES};
use super::conditions::{conditions_around, conditions_in, conditions_of_macros, macro_of, Condition, Flag, Macros};
use super::file_facts::{Facts, FileFacts};
use super::givers::place_in;
use super::in_macros::place_to_ask;
use super::left_out::flags_of;
use super::places::Place;
use super::setting::Setting;
use super::typed::{file_of, name_of, Texts};
use super::without_index::own_name;
use crate::lsp::editing::declared_files::{declared_with, named_in, Line};
use crate::lsp::navigation::live_db_for;
use crate::lsp::position_converter::PositionConverter;
use ridx_format::{canonicalize_best_effort, canonicalize_cached, raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
use ridx_syntax::SyntaxKind;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

/// When a file was written, and its length.
pub(super) type Stamp = (SystemTime, u64);

/// What is known of a file with a `#[cfg(…)]`, or of one that is left out as a whole.
#[derive(Default)]
struct Conditional {
    /// The hash that the index has of its text, or 0 when it has none.
    hash: u64,
    /// That of a file that the index does not have.
    stamp: Option<Stamp>,
    /// Whether the conditions of the lines that lead to such a file leave it out.
    is_off: bool,
    /// The names in its code that is left out.
    names: HashSet<String>,
    /// Those in the calls of macros that leave out what they are called with.
    called: HashSet<String>,
    conditions: BTreeSet<Condition>,
    /// The conditions that its macros put around what they are called with.
    macros: Macros,
}

/// These files of a workspace. Kept until another index is loaded, and longer for those that it has the same text of, while it is of the
/// same configuration.
#[derive(Default)]
pub(super) struct NamesLeftOut {
    of: Option<IndexId>,
    /// The folder of the workspace.
    root: PathBuf,
    /// The same of other workspaces, by their folders.
    aside: HashMap<PathBuf, NamesLeftOut>,
    /// What the text of each file tells.
    facts: FileFacts,
    /// The number of [`Sources`] that this was compared with the files at, and when that was.
    number: u64,
    looked: Option<Instant>,
    /// The files that had another text on disk than the one that was indexed.
    seen: Arc<Changed>,
    variant: Option<String>,
    files: BTreeMap<String, Conditional>,
    /// The macros of all files.
    macros: Macros,
    /// The conditions of the lines that lead to each file from the root of its crate.
    around: BTreeMap<String, BTreeSet<Condition>>,
    /// The files that are one module, each in another configuration: those of `#[cfg_attr(windows, path = "windows.rs")] mod sys;`.
    of_one_module: BTreeMap<String, BTreeSet<String>>,
    /// The line that declares each file: the text that has it, and the byte of the name there.
    declared: BTreeMap<String, (String, usize)>,
    /// Where files would be that a `mod` line names and that are not there yet.
    missing: Vec<PathBuf>,
}

impl NamesLeftOut {
    /// The files of `ws` that have the name `name` in code that is left out.
    pub fn files(&mut self, ws: &WorkspaceIndex, sources: &mut Sources, name: &str) -> Vec<String> {
        self.update(ws, sources);
        self.files.iter().filter(|(_, of)| of.names.contains(name) || of.called.contains(name)).map(|(file, _)| file.clone()).collect()
    }

    /// The files of the crates of `ws` that the index does not have.
    pub fn new_files(&mut self, ws: &WorkspaceIndex, sources: &mut Sources) -> Vec<String> {
        self.update(ws, sources);
        self.files.keys().filter(|file| self.is_new(file)).cloned().collect()
    }

    /// Whether `file` is one of them.
    pub fn is_new(&self, file: &str) -> bool {
        self.files.get(file).is_some_and(|of| of.stamp.is_some() && !of.is_off)
    }

    fn update(&mut self, ws: &WorkspaceIndex, sources: &mut Sources) {
        if self.root != root_of(ws) {
            let mut aside = std::mem::take(&mut self.aside);
            let last = std::mem::replace(self, aside.remove(root_of(ws)).unwrap_or_default());
            if aside.len() + 1 >= WORKSPACES {
                aside.clear();
            }
            aside.insert(last.root.clone(), last);
            (self.aside, self.root) = (aside, root_of(ws).to_path_buf());
        }
        let (key, files) = (Some(id_of(ws)), sources.of(ws));
        if self.of != key || self.number != sources.number || self.looked.is_none_or(|at| at.elapsed() >= FRESH) {
            // No index tells of a change in a file that it does not have. It can declare others, and macros.
            let is_changed = |(file, of): (&String, &Conditional)| of.stamp.is_some() && stamp(file) != of.stamp;
            let seen = sources.seen(ws);
            if self.of != key || !seen.is_none_or(|seen| seen.is_same(&self.seen)) || self.files.iter().any(is_changed) || self.missing.iter().any(|file| file.exists()) {
                self.seen = seen.cloned().unwrap_or_default();
                self.read(ws, &files);
                self.of = key;
            }
            (self.number, self.looked) = (sources.number, Some(Instant::now()));
        }
    }

    pub fn macros(&self) -> &Macros {
        &self.macros
    }

    /// The files that are the module of `file` in other configurations.
    pub fn of_same_module(&self, file: &str) -> impl Iterator<Item = &String> {
        self.of_one_module.get(file).into_iter().flatten()
    }

    /// The place to ask about `def` in the indexed texts: of a module with a file of its own that is in the line `mod name;`.
    pub fn place_to_ask(&self, texts: &Texts<'_>, def: &ResolvedDefinition<'_>, conv: &mut PositionConverter) -> (String, Place) {
        let line = self.declared.get(&file_of(def)).filter(|_| def.kind == DefKind::Mod && (def.start_line, def.start_col) == (1, 1));
        let place = line.and_then(|(by, at)| {
            let text = texts.files.get(by).map(|moved| moved.indexed.as_str().into()).or_else(|| texts.text_now(by))?;
            let is_name = |name: Range<usize>| name.start == *at && raw_names::is_token_of(&text[name], own_name(def));
            let is_there = text.is_char_boundary(*at) && raw_names::token_at(&text, *at).is_some_and(is_name);
            is_there.then(|| (by.clone(), place_in(&text, *at)))
        });
        place.unwrap_or_else(|| place_to_ask(texts.ws, def, conv))
    }

    /// The conditions of the lines that lead to `file`. Where they do not hold it is no part of the crate.
    pub fn around(&self, file: &str) -> BTreeSet<Condition> {
        self.around.get(file).cloned().unwrap_or_default()
    }

    /// Whether these conditions leave out `file`.
    fn is_left_out(&self, ws: &WorkspaceIndex, file: &str) -> bool {
        let is_set = flags_of(ws, file);
        self.around.get(file).is_some_and(|conditions| !conditions.iter().all(|one| Setting::default().holds(one, &is_set)))
    }

    /// The files that have another text in `setting`.
    pub fn changed<'a>(&'a self, setting: &'a Setting, is_set: &'a dyn Fn(&Flag) -> bool) -> impl Iterator<Item = &'a String> + 'a {
        self.files.iter().filter(|(_, of)| of.conditions.iter().any(|one| setting.changes(one, is_set))).map(|(file, _)| file)
    }

    fn read(&mut self, ws: &WorkspaceIndex, sources: &[(String, u64)]) {
        let variant = ws.active_variant_id().map(str::to_string);
        let mut before = std::mem::take(&mut self.files);
        if self.variant != variant {
            before.clear();
            self.variant = variant;
        }
        let read = |file: &Path| std::fs::read_to_string(file).ok();
        let changed: HashSet<&String> = self.seen.files().collect();
        let sources: Vec<(String, u64)> = sources.iter().map(|(file, hash)| (file.clone(), if changed.contains(file) { 0 } else { *hash })).collect();
        self.facts.read(&sources);
        for (file, hash) in &sources {
            let Some(facts) = self.facts.get(file).filter(|facts| !facts.conditions.is_empty()) else { continue };
            let known = before.remove(file).filter(|known| known.hash == *hash && *hash != 0);
            let of = known.or_else(|| Some(Conditional { hash: *hash, ..conditional(ws, file, &read(Path::new(file))?, facts) }));
            self.files.extend(of.map(|of| (file.clone(), of)));
        }
        let live = live_db_for(ws);
        let mut roots = live.lock().unwrap_or_else(|e| e.into_inner()).roots(ws);
        roots.extend(self.seen.targets.iter().cloned());
        let indexed: HashMap<PathBuf, &String> = sources.iter().map(|(file, _)| (canonicalize_cached(Path::new(file)), file)).collect();
        let missing = RefCell::new(BTreeSet::new());
        let named_of = |file: &Path| {
            if let Some((path, name)) = indexed.get_key_value(file).or_else(|| indexed.get_key_value(&canonicalize_cached(file))) {
                return Some((path.clone(), Arc::clone(&self.facts.get(name)?.named)));
            }
            let text = read(file);
            if text.is_none() {
                missing.borrow_mut().insert(file.to_path_buf());
            }
            Some((canonicalize_best_effort(file), Arc::new(named_in(&text?))))
        };
        let lines: Vec<BTreeMap<PathBuf, Line>> = roots.iter().map(|root| declared_with(root, true, named_of)).collect();
        // A module has one of `name.rs` and `name/mod.rs`.
        self.missing = missing.into_inner().into_iter().filter(|file| !other_place(file).is_some_and(|other| other.exists())).collect();
        let left_out: BTreeSet<&PathBuf> = lines.iter().flat_map(BTreeMap::keys).filter(|file| !indexed.contains_key(*file)).collect();
        for file in &left_out {
            let Some(text) = read(file) else { continue };
            let name = name_of(file);
            self.files.insert(name.clone(), as_a_whole(&name, &text));
        }
        self.macros.clear();
        for (name, conditions) in self.files.values().flat_map(|of| &of.macros) {
            self.macros.entry(name.clone()).or_default().extend(conditions.iter().cloned());
        }
        let (macros, facts) = (&self.macros, &self.facts);
        let has_call = |file: &str| facts.get(file).is_some_and(|facts| facts.has_call_of(macros));
        for (file, hash) in &sources {
            let text = has_call(file).then(|| read(Path::new(file))).flatten();
            let called = text.map(|text| names_in_calls(&text, macros, &flags_of(ws, file))).unwrap_or_default();
            if self.files.contains_key(file) || !called.is_empty() {
                self.files.entry(file.clone()).or_insert_with(|| Conditional { hash: *hash, ..Conditional::default() }).called = called;
            }
        }
        self.of_one_module.clear();
        self.declared.clear();
        self.around.clear();
        // Where no `mod` line is behind a condition.
        let is_plain = |file: &PathBuf| {
            let known = indexed.get(file).and_then(|file| facts.get(file));
            known.is_some_and(|facts| facts.conditions.is_empty() && !facts.has_call_of(macros))
        };
        for lines in &lines {
            let name = |file: &PathBuf| indexed.get(file).map_or_else(|| name_of(file), |name| name.to_string());
            let declared = lines.iter().filter_map(|(file, line)| line.as_ref().map(|(by, at)| (name(file), (name(by), *at))));
            self.declared.extend(declared);
            for (file, module) in modules_of(lines, macros, is_plain) {
                let file = name(file);
                if !module.others.is_empty() {
                    self.of_one_module.entry(file.clone()).or_default().extend(module.others.into_iter().map(name));
                }
                // Several crates can have it.
                match self.around.get_mut(&file) {
                    Some(known) if known.len() > module.conditions.len() => *known = module.conditions,
                    Some(_) => {}
                    None => _ = self.around.insert(file, module.conditions),
                }
            }
        }
        let off: BTreeSet<String> = self.files.iter().filter(|(file, of)| of.stamp.is_some() && self.is_left_out(ws, file)).map(|(file, _)| file.clone()).collect();
        self.files.iter_mut().filter(|(file, _)| off.contains(*file)).for_each(|(_, of)| of.is_off = true);
    }
}

/// `name/mod.rs` for `name.rs`, and the other way round.
fn other_place(file: &Path) -> Option<PathBuf> {
    if file.file_name()? == "mod.rs" {
        let folder = file.parent()?;
        return Some(folder.with_file_name(format!("{}.rs", folder.file_name()?.to_str()?)));
    }
    Some(file.with_extension("").join("mod.rs"))
}

/// What is left out of `text`, the file `file` with the facts `facts`.
fn conditional(ws: &WorkspaceIndex, file: &str, text: &str, facts: &Facts) -> Conditional {
    let parts = live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).left_out_code(ws, file, None);
    let names = parts.into_iter().filter_map(|part| text.get(part)).flat_map(names_in).collect();
    Conditional { names, conditions: facts.conditions.clone(), macros: facts.macros.clone(), ..Conditional::default() }
}

/// The same of a file that is left out as a whole.
fn as_a_whole(file: &str, text: &str) -> Conditional {
    let (conditions, macros, names) = (conditions_in(text), conditions_of_macros(text), names_in(text).collect());
    Conditional { stamp: stamp(file), conditions, macros, names, ..Conditional::default() }
}

pub(super) fn stamp(file: &str) -> Option<Stamp> {
    let meta = std::fs::metadata(file).ok()?;
    Some((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len()))
}

/// The names that `text` calls macros with which put a condition around them that does not hold: `cfg_windows! { mod pipe; }`.
fn names_in_calls(text: &str, macros: &Macros, is_set: &dyn Fn(&Flag) -> bool) -> HashSet<String> {
    let is_off = |conditions: &BTreeSet<Condition>| !conditions.iter().all(|one| Setting::default().holds(one, is_set));
    let off: Vec<&str> = macros.iter().filter(|(_, conditions)| is_off(conditions)).map(|(name, _)| name.as_str()).filter(|name| text.contains(*name)).collect();
    if off.is_empty() {
        return HashSet::new();
    }
    let tree = ridx_syntax::parse(text);
    let calls = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == SyntaxKind::MacroCall);
    calls.filter(|&call| macro_of(&tree, call).is_some_and(|name| off.contains(&name))).flat_map(|call| names_in(tree.text(call))).collect()
}

fn names_in(text: &str) -> impl Iterator<Item = String> + '_ {
    raw_names::tokens(text).map(|name| raw_names::of_token(&text[name]).to_string())
}

/// What the `mod` lines of a crate tell of one of its files.
#[derive(Default)]
struct Module<'l> {
    /// The conditions of those that lead to it from the root.
    conditions: BTreeSet<Condition>,
    /// The other files that lines beside its own declare as a module of the same name.
    others: Vec<&'l PathBuf>,
}

/// The files of a crate with what is known of each. `lines`: the line that declares it. `is_plain`: whether a file has no such line behind a condition.
fn modules_of<'l>(lines: &'l BTreeMap<PathBuf, Line>, macros: &Macros, is_plain: impl Fn(&PathBuf) -> bool) -> Vec<(&'l PathBuf, Module<'l>)> {
    let mut declared: BTreeMap<&PathBuf, Vec<(&PathBuf, usize)>> = BTreeMap::new();
    for (file, line) in lines {
        if let Some((by, at)) = line {
            declared.entry(by).or_default().push((file, *at));
        }
    }
    let mut own: HashMap<&PathBuf, Module<'l>> = HashMap::new();
    for (by, files) in declared.into_iter().filter(|(by, _)| !is_plain(by)) {
        let text = std::fs::read_to_string(by).unwrap_or_default();
        if !text.contains("cfg") && !macros.keys().any(|name| text.contains(name.as_str())) {
            continue;
        }
        let tree = ridx_syntax::parse(&text);
        // The name with those of the modules around it: `mod a { mod sys; }` is no other `mod b { mod sys; }`.
        let path = |at: usize| {
            let around = tree.ancestors(tree.covering(at)).filter_map(|node| tree.child(node, SyntaxKind::Name).filter(|_| tree.kind(node) == SyntaxKind::Module));
            let own = raw_names::token_at(&text, at).map(|name| raw_names::of_token(&text[name]));
            own.into_iter().chain(around.map(|name| raw_names::of_token(tree.text(name)))).collect::<Vec<_>>()
        };
        for &(file, at) in &files {
            let others = files.iter().filter(|&&(other, of)| other != file && path(of) == path(at)).map(|(other, _)| *other).collect();
            own.insert(file, Module { conditions: conditions_around(&tree, at, macros), others });
        }
    }
    let all = |file: &PathBuf| {
        let (mut found, mut next, mut seen) = (BTreeSet::new(), Some(file), HashSet::new());
        while let Some(file) = next.filter(|file| seen.insert(*file)) {
            found.extend(own.get(file).into_iter().flat_map(|module| &module.conditions).cloned());
            next = lines.get(file).and_then(|line| line.as_ref()).map(|(by, _)| by);
        }
        found
    };
    lines.keys().map(|file| (file, Module { conditions: all(file), others: own.get(file).map(|module| module.others.clone()).unwrap_or_default() })).collect()
}
