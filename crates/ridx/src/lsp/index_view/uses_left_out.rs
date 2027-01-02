/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The uses of a name in code that a `#[cfg(…)]` leaves out, for another platform or without a feature. The index has nothing of them, and a
//! rename that passes over them breaks that code. The rest of the answer comes from [`IndexView::uses`].

use super::alternatives::In;
use super::asked_there::{Asking, ByConditions};
use super::conditions::{conditions_around, Condition};
use super::flags::flags_of;
use super::found::{starts, without, Found};
use super::givers::{place_in, Givers};
use super::left_out::Configuration;
use super::names_left_out::{NamesLeftOut, Units};
use super::places::Span;
use super::setting::{IsSet, Setting};
use super::target::{Item, New, Target};
use super::typed::{file_of, is_item, name_of, Same, Texts, Told, Uses};
use super::uses::{external_symbol, is_external, is_keyword, text_of, uri_of};
use super::without_index::{is_seen_elsewhere, item_at, message, name_to_look_for, own_name};
use super::{about, byte_at, byte_of_place, edited, of_index, Asked, Handler, IndexView, World};
use crate::lsp::closed_files::is_of_library;
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::position_converter::{Moved, PositionConverter};
use ridx_format::{raw_names, DefKind, WorkspaceIndex};
use ridx_syntax::{use_leaves, SyntaxKind};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

/// The places that a rename leaves as they are, as it is not known what the name is there.
#[derive(Default)]
pub(super) struct Left {
    name: String,
    places: BTreeSet<In>,
    /// Those that it does change, for an item that is left out, in code that is not: here they name something else.
    pub shared: BTreeSet<In>,
    /// What other configurations have in place of the item.
    pub others: BTreeSet<In>,
}

impl Left {
    pub fn add(&mut self, others: Self) {
        self.places.extend(others.places);
        self.shared.extend(others.shared);
        self.others.extend(others.others);
    }

    /// What is shown of those that `answer`, the edits of the rename, has not changed.
    pub fn message(self, ws: &WorkspaceIndex, answer: &Value) -> Option<String> {
        let mut changed = HashSet::new();
        starts(answer, "", &mut changed);
        let lines: BTreeSet<(String, u32)> = self.places.into_iter().filter(|place| !changed.contains(place)).map(|(file, at)| (file, at.0 + 1)).collect();
        (!lines.is_empty()).then(|| message(&self.name, ws, &Vec::from_iter(lines), &[]))
    }
}

impl IndexView {
    /// The answer of `handler` to a question about the uses of a name, with those in code that is left out. `left`: gets the places that a rename
    /// does not change, as it is not known what is there.
    pub(super) fn all_uses(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>, left: &mut Left) -> LspResult<Value> {
        (self.declared, self.is_gone) = (Vec::new(), false);
        // A question about a use is one about its item, and that is known where the index has it.
        if let Some((question, is_of_library)) = self.about_item(msg, &mut world) {
            let mut answer = self.all_uses(&question, world, handler, left)?;
            // Asked in the source of a library it has the uses in that file too.
            let (uri, at) = (&question["params"]["textDocument"]["uri"], &question["params"]["position"]);
            answer.as_array_mut().filter(|_| is_of_library).into_iter().for_each(|places| places.retain(|one| one["uri"] != *uri || one["range"]["start"] == *at));
            return Ok(answer);
        }
        let known = self.uses(msg, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler);
        let (asked, files) = (Asked::of(msg), edited(world.mr, world.ov));
        let Some((ws, at)) = world.mr.find_workspace_for_path(Path::new(&asked.file)).zip(asked.at) else { return known };
        let text = text_of(&asked, &mut world);
        // A rename is refused there, and highlights are in the file.
        let is_asked = msg["method"] == "textDocument/references" || !is_of_library(ws, &asked.file);
        let Some(word) = raw_names::token_at(&text, byte_at(&text, at)).filter(|_| is_asked) else { return known };
        let texts = Texts { ws, now: world.ov, files: &files };
        let place = (at, &*text, word.start);
        let Some(name) = name_to_look_for(&asked, place, &texts, &text[word.clone()]).filter(|name| !is_keyword(name)) else { return known };
        let is_rename = msg["method"] == "textDocument/rename";
        let mut with_name = self.left_out.files(ws, &mut self.sources, &name);
        self.left_out.texts.begin(texts.now);
        if msg["method"] == "textDocument/documentHighlight" {
            // One is asked for wherever the cursor rests.
            let is_there = || texts.is_unknown_and_left_out(&asked, (at, &text, word.start)) || files.get(&asked.file).is_some_and(|moved| moved.is_unindexed);
            with_name.retain(|file| *file == asked.file && is_there());
        }
        if with_name.is_empty() {
            return known;
        }
        // The line that leads to a file can have the condition.
        let conditions = conditions_of((&asked.file, &text, word.start), &self.left_out);
        let is_off = || are_off(&conditions, &self.left_out.flags(ws, &asked.file).1) || texts.is_off(&asked.file, &text, word.start);
        let known = match known {
            // What only such code declares is new to the index, and so is the file that a module has there.
            Err(error) if is_rename && error.message.starts_with("No renameable symbol") && is_off() => (json!({ "changes": {} }), Some(error)),
            known => (known?, None),
        };
        let (known, error) = known;
        let there = self.item_left_out((&asked, &text, word.start), &conditions, &texts, is_rename).map(|item| self.left_out.or_compiled(&texts, item));
        let item = item_at(&asked, place, &texts, is_rename).map(|item| self.left_out.or_compiled(&texts, item));
        // What was found so far is about the item that the compiled code has in its place.
        let is_other = there.as_ref().zip(item.as_ref()).is_some_and(|(there, item)| !is_one(there, item));
        let known = match is_other {
            true if is_rename => json!({ "changes": {} }),
            true => json!([]),
            false => known,
        };
        let item = there.or(item);
        let Some(item) = item.filter(|item| item.as_ref().map_or(true, |item| is_seen_elsewhere(item.kind))) else {
            let mut changed = HashSet::new();
            starts(&known, &asked.uri, &mut changed);
            if is_rename && is_guess(&changed, &asked, &text, word.start) && is_off() {
                return Err(LspError::request_failed(format!("Cannot rename `{name}`: a `cfg` leaves the code out here, and it is not known what the name stands for")));
            }
            return error.map_or(Ok(known), Err);
        };
        if is_rename && is_external(ws, &item) {
            return Err(external_symbol(&name));
        }
        let is_given = item.as_ref().is_ok_and(|def| !raw_names::is_token_of(&name, own_name(def)));
        let target = match item {
            Ok(def) => {
                let items = if is_rename { ws.items_of_rename(&def) } else { texts.reference_items(&def, &asked.file, &text, at) };
                // The line of a module leads to another file in another configuration, or another line leads to its file.
                let others = if def.kind == DefKind::Mod { self.left_out.others_of_module(&texts, &def, &mut of_index(&files)) } else { HashSet::new() };
                Target::Indexed(def, others, Some(items))
            }
            Err(place) => {
                let mut new = texts.new_at(place);
                new.also = self.left_out.places_of_module(&texts, &new);
                Target::New(new)
            }
        };
        let kind = match &target {
            Target::Indexed(def, ..) => def.kind,
            Target::New(new) => new.kind,
        };
        let known = match &target {
            // What the handler has of such an item goes by the text of its file.
            Target::New(new) if self.left_out.is_off(&asked.file) && name_of(&new.place.file) == asked.file || texts.is_of_left_out(&new.place) => {
                without(known, &asked.uri, &with_name)
            }
            _ => known,
        };
        let uses = Uses { texts, name: &name, target: &target };
        let mut conv = of_index(&files);
        let givers = is_given.then(|| Givers::of(texts, &target, &name, &mut conv));
        let mut found = Found::new(msg, known);
        let (mut told, mut told_left_out) = (HashSet::new(), HashSet::new());
        starts(&found.value, &asked.uri, &mut told);
        // The names in each package, and in its files that are compiled with the same flags, by the conditions that they are behind.
        let text_now = |file: &str| texts.now.get(file).map(|open| open.text.clone()).or_else(|| std::fs::read_to_string(file).ok());
        let mut left_out: BTreeMap<(&Path, u64), ByConditions> = BTreeMap::new();
        let of = match &target {
            Target::Indexed(def, ..) => file_of(def),
            Target::New(new) => name_of(&new.place.file),
        };
        for file in with_name {
            let is_of_crate = || is_item(kind) && self.left_out.are_of_one_crate(&file, &of);
            let can_be = |units: &&Units| uses.can_be_in_one(&file, &units.owners) || uses.is_in_library_of(&units.owners) || is_of_crate();
            let Some(units) = self.left_out.units(ws, &file).filter(can_be) else { continue };
            let Some(moved) = files.get(&file).cloned().or_else(|| Some(Arc::new(as_it_is(units.is_indexed, text_now(&file)?)))) else { continue };
            let Some(package) = units.package.as_deref() else { continue };
            for (span, mut conditions) in uses.left_out(&file, (&moved, &units.compiled_in), &self.left_out) {
                conditions.extend(self.left_out.around(&file));
                let places = left_out.entry((package, units.flags)).or_default().entry(conditions).or_default();
                match places.last_mut().filter(|(last, ..)| *last == file) {
                    Some((.., spans)) => _ = spans.insert(span),
                    None => places.push((file.clone(), Arc::clone(&moved), HashSet::from([span]))),
                }
            }
        }
        // Where the target is, and the conditions that it is behind.
        let place = match &target {
            Target::New(new) => Some(new.place.clone()),
            Target::Indexed(def, ..) => texts.place_now(def).filter(|_| is_item(def.kind)),
        };
        let declared_in = place.as_ref().and_then(|place| package_of(ws, &name_of(&place.file)));
        let behind = place.filter(|_| declared_in.is_some()).and_then(|place| {
            let file = name_of(&place.file);
            let text = texts.text_now(&file)?;
            // At the start of its file a module is behind what all of the file is, and the end is behind nothing else.
            let is_file = (place.line, place.col) == (1, 1) && kind == DefKind::Mod;
            let at = if is_file { text.len() } else { byte_of_place(&text, &place) };
            Some(conditions_of((&file, &text, at), &self.left_out))
        });
        let mut behind = behind.unwrap_or_default();
        if let Target::Indexed(def, ..) = &target {
            // It is compiled.
            let is_set = flags_of(ws, &file_of(def));
            behind.retain(|one| Setting::default().holds(one, &is_set));
        }
        let flags: Vec<_> = left_out.values().map(|names| self.left_out.flags(ws, names.values().flatten().next().map_or("", |(file, ..)| file)).1).collect();
        let (mut all, none) = (Vec::new(), BTreeSet::new());
        for (((package, number), names), is_set) in left_out.into_iter().zip(&flags) {
            // The features of another package are others.
            let behind = if declared_in == Some(package) { &behind } else { &none };
            let mut asking = Asking::new((&uses, givers.as_ref()), &self.left_out, ((package, number), is_set), names);
            asking.run(behind, is_rename, &mut told, &mut conv);
            all.push(asking);
        }
        for asking in &all {
            let (known, unknown) = asking.answers();
            for (file, moved, names) in known {
                told_left_out.extend(names.iter().map(|((start, _), _)| (file.to_string(), *start)));
                found.add((file, &uri_of(file, texts.now), moved), kind, &name, names)?;
            }
            left.places.extend(unknown);
            // Another configuration is asked what all uses are there, so these are known by now.
            if is_rename {
                left.others.extend(asking.others(&told, &mut conv));
            }
        }
        if let Target::New(new) = &target {
            let sources = self.sources.of(ws);
            let sources = sources.iter().map(|(file, _)| file).filter(|file| found.is_about(file, &asked));
            for (file, moved, names) in in_compiled_code(&uses, (new, &behind), &self.left_out, sources.collect(), &mut conv) {
                // This configuration has nothing in place of what it leaves out. An example can be compiled with the item.
                let has_other = is_rename && are_off(&behind, &self.left_out.flags(ws, &file).1);
                left.shared.extend(names.iter().map(|((start, _), _)| (file.clone(), *start)).filter(|place| has_other && !told_left_out.contains(place)));
                found.add((&file, &uri_of(&file, texts.now), &moved), kind, &name, names)?;
            }
        }
        if is_rename && found.value["changes"].as_object().is_some_and(|changes| changes.is_empty()) {
            return error.map_or(Ok(found.value), Err);
        }
        left.name = name;
        self.declared.extend(found.declared);
        Ok(found.value)
    }

    /// The question `msg` about the declaration of the item that a name in code which is left out stands for, when the index has that item, and whether that is
    /// one of a library.
    fn about_item(&mut self, msg: &Value, world: &mut World<'_>) -> Option<(Value, bool)> {
        let (asked, files) = (Asked::of(msg), edited(world.mr, world.ov));
        let (ws, at) = world.mr.find_workspace_for_path(Path::new(&asked.file)).zip(asked.at)?;
        let is_asked = msg["method"] == "textDocument/references" || msg["method"] != "textDocument/documentHighlight" && !is_of_library(ws, &asked.file);
        let text = text_of(&asked, world);
        let word = raw_names::token_at(&text, byte_at(&text, at)).filter(|_| is_asked)?;
        let (texts, written) = (Texts { ws, now: world.ov, files: &files }, raw_names::of_token(&text[word.clone()]));
        if !self.left_out.files(ws, &mut self.sources, written).contains(&asked.file) {
            return None;
        }
        let name = name_to_look_for(&asked, (at, &text, word.start), &texts, written).filter(|name| !is_keyword(name))?;
        self.left_out.texts.begin(texts.now);
        let conditions = conditions_of((&asked.file, &text, word.start), &self.left_out);
        let item = self.item_left_out((&asked, &text, word.start), &conditions, &texts, msg["method"] == "textDocument/rename")?;
        let def = self.left_out.or_compiled(&texts, item).ok().filter(|def| raw_names::is_token_of(&name, own_name(def)))?;
        let (file, place) = texts.now_of(&def, self.left_out.place_to_ask(&texts, &def, &mut of_index(&files)))?;
        // The root of a crate has no name in its text.
        let there = texts.text_now(&file)?;
        let has_name = raw_names::token_at(&there, byte_at(&there, place)).is_some_and(|token| raw_names::is_token_of(&there[token], &name));
        ((&file, place) != (&asked.file, place_in(&text, word.start)) && has_name).then(|| (about(msg, &uri_of(&file, texts.now), place), is_of_library(ws, &file)))
    }

    /// What a rename at the byte `at` of `text`, the document asked about, is about when the code there is left out.
    pub(super) fn renamed_left_out<'w>(&mut self, (asked, text, at): (&Asked, &str, usize), texts: &Texts<'w>) -> Option<Item<'w>> {
        self.left_out.files(texts.ws, &mut self.sources, &text[raw_names::token_at(text, at)?]);
        self.left_out.texts.begin(texts.now);
        let conditions = conditions_of((&asked.file, text, at), &self.left_out);
        self.item_left_out((asked, text, at), &conditions, texts, true).map(|item| self.left_out.or_compiled(texts, item))
    }

    /// What the name at the byte `at` of `text`, the document asked about, is when `conditions` leave the code there out: in the nearest configuration that has
    /// that code, or in the one with all features. Another file can choose the item there.
    fn item_left_out<'w>(&self, (asked, text, at): (&Asked, &str, usize), conditions: &BTreeSet<Condition>, texts: &Texts<'w>, is_rename: bool) -> Option<Item<'w>> {
        let (ws, file) = (texts.ws, asked.file.as_str());
        let (flags, is_set) = self.left_out.flags(ws, file);
        let package = package_of(ws, file).filter(|_| are_off(conditions, &is_set))?;
        [false, true].into_iter().find_map(|has_all| {
            let setting = self.left_out.setting(ws, (package, flags, &is_set), conditions, has_all)?;
            let changed = self.left_out.changed(ws, (package, flags, &setting), &is_set, texts.now);
            let _there = Configuration::new(texts, (Some(package), flags), (&setting, changed), std::iter::once(file));
            // A module with a file of its own is told by that.
            texts.item_there((file, text, at), is_rename).filter(|item| item.as_ref().err().is_none_or(|place| is_item(texts.new_at(place.clone()).kind)))
        })
    }
}

/// Whether `changed`, the places that a rename at the byte `at` of `text` changes, were found by the spelling of the name in the whole workspace. Those
/// of a variable are all in one function, and a name that a `use … as` gives is known in its file.
fn is_guess(changed: &HashSet<In>, asked: &Asked, text: &str, at: usize) -> bool {
    let tree = ridx_syntax::parse(text);
    let node = tree.covering(at);
    let around = std::iter::once(node).chain(tree.ancestors(node)).find(|&node| tree.kind(node).is_item()).map_or(0..text.len(), |item| tree.range(item));
    let is_outside = |(file, at): &In| *file != asked.file || !around.contains(&byte_at(text, *at));
    let uses = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == SyntaxKind::Use);
    let mut given = uses.flat_map(|node| use_leaves(&tree, node)).filter_map(|leaf| leaf.alias);
    changed.iter().any(is_outside) && !given.any(|alias| changed.contains(&(asked.file.clone(), place_in(text, alias.start))))
}

/// Whether both are one item.
fn is_one(one: &Item<'_>, other: &Item<'_>) -> bool {
    match (one, other) {
        (Ok(one), Ok(other)) => (one.path, one.start_line, one.start_col) == (other.path, other.start_line, other.start_col) && one.resolved_path() == other.resolved_path(),
        (Err(one), Err(other)) => one == other,
        _ => false,
    }
}

/// The conditions that the code at the byte `at` of `text`, the file `file`, is behind.
fn conditions_of((file, text, at): (&str, &str, usize), left_out: &NamesLeftOut) -> BTreeSet<Condition> {
    let mut conditions = left_out.around(file);
    if text.contains("cfg") || !left_out.macros().is_empty() {
        conditions.extend(conditions_around(&ridx_syntax::parse(text), at, left_out.macros()));
    }
    conditions
}

/// Whether what is compiled lacks code behind `conditions`.
fn are_off(conditions: &BTreeSet<Condition>, is_set: IsSet<'_>) -> bool {
    !conditions.iter().all(|one| Setting::default().holds(one, is_set))
}

/// The uses of `new`, the target of `uses`, in the compiled code of its package when `behind`, its [conditions](conditions_of), leave it out: where it is
/// there, the names stand for it, and here for what this configuration has in its place. `files`: the ones that are looked at.
fn in_compiled_code(
    uses: &Uses<'_>,
    (new, behind): (&New<'_>, &BTreeSet<Condition>),
    left_out: &NamesLeftOut,
    files: Vec<&String>,
    conv: &mut PositionConverter,
) -> Vec<(String, Arc<Moved>, Told)> {
    let (texts, ws, declared_in) = (&uses.texts, uses.texts.ws, name_of(&new.place.file));
    let (flags, is_set) = left_out.flags(ws, &declared_in);
    let Some(package) = package_of(ws, &declared_in).filter(|_| is_item(new.kind) && are_off(behind, &is_set)) else { return Vec::new() };
    let setting = left_out.setting(ws, (package, flags, &is_set), behind, false).unwrap_or_default();
    // Code that is compiled here can be left out there.
    let holds = |conditions: BTreeSet<Condition>| conditions.iter().all(|one| setting.holds(one, &is_set));
    let of_package = |file: &&String| package_of(ws, file) == Some(package) && holds(left_out.around(file));
    let files = files.into_iter().filter(of_package).filter_map(|file| {
        let moved = texts.files.get(file).cloned().or_else(|| Some(Arc::new(as_it_is(true, texts.text_now(file)?.into_owned()))))?;
        let (names, parsed) = uses.names((file, &moved), |_, _| true)?;
        let spans: HashSet<Span> = names.into_iter().filter(|(_, at)| holds(conditions_around(parsed.tree(), *at, left_out.macros()))).map(|(span, _)| span).collect();
        Some((file, moved, spans)).filter(|(.., spans)| !spans.is_empty())
    });
    let files: Vec<_> = files.collect();
    if files.is_empty() {
        return Vec::new();
    }
    let changed = left_out.changed(ws, (package, flags, &setting), &is_set, texts.now);
    let there = Configuration::new(texts, (Some(package), flags), (&setting, changed), files.iter().map(|(file, ..)| file.as_str()));
    let mut found = Vec::new();
    for (file, moved, spans) in files {
        let mut names = uses.told_there(&there, (file, &moved), &spans, conv, &mut |_, _| {});
        // An example can be compiled with the item. What the types there lead to its index tells, where the item has the same place.
        for ((start, _), same) in names.iter_mut().filter(|(_, same)| *same == Same::Unknown) {
            let def = texts.before(file, &moved, *start).map(|(def, _)| def);
            *same = Same::from(def.is_some_and(|def| (def.start_line, def.start_col) == (new.place.line, new.place.col) && file_of(&def) == declared_in));
        }
        // The line of a module is there also when its file leaves itself out.
        names.retain(|(_, same)| matches!(same, Same::Yes | Same::Declared));
        if !names.is_empty() {
            found.push((file.clone(), moved, names));
        }
    }
    found
}

/// The folder of the package that `file` is in.
fn package_of<'w>(ws: &'w WorkspaceIndex, file: &str) -> Option<&'w Path> {
    ws.source_root_at(*ws.reader_indices_for_file(file).first()?)
}

/// A file with the text `text`, that the index has or has nothing of.
fn as_it_is(is_indexed: bool, text: String) -> Moved {
    if is_indexed {
        Moved::new(text.clone(), text)
    } else {
        Moved::unindexed(text)
    }
}
