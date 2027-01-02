/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The `use … as` that give an item one name, in the texts of now. Two modules can do that, each for itself: a name in new text goes by
//! one of them, and what it stands for does not tell by which.

use super::places::{byte_of, byte_of_col, character_of};
use super::target::Target;
use super::typed::{Same, Texts, Uses};
use super::uses::is_keyword;
use super::Place;
use crate::lsp::editing::alias_names::{Import, Parsed, Text};
use crate::lsp::editing::alias_scopes::step;
use crate::lsp::position_converter::{Moved, PositionConverter};
use ridx_format::{raw_names, ResolvedDefinition, WorkspaceIndex};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub(super) fn text_of(text: &str) -> Text {
    Text { file: String::new(), text: text.to_string() }
}

pub(super) fn place_in(text: &str, byte: usize) -> Place {
    let start = text[..byte].rfind('\n').map_or(0, |end| end + 1);
    (text[..byte].matches('\n').count() as u32, character_of(&text[start..], byte - start))
}

/// One that gives the name.
pub(super) struct Giver {
    pub file: String,
    /// The place of the name behind `as`.
    pub now: Place,
    /// The one that the indexed text has, if it has the name.
    pub before: Option<Place>,
    /// The paths of the module it is in. None of one in a block, whose name is only there.
    modules: Vec<String>,
}

/// By which one a name is there.
pub(super) enum By<'g> {
    One(&'g Giver),
    /// By a `use` of something else.
    Another,
    Unknown,
}

pub(super) struct Givers<'a> {
    texts: Texts<'a>,
    name: &'a str,
    all: Vec<Giver>,
}

impl<'a> Givers<'a> {
    /// Those that give the item `target` the name `name`.
    pub fn of(texts: Texts<'a>, target: &Target<'_>, name: &'a str, conv: &mut PositionConverter) -> Self {
        let uses = Uses { texts, name, target };
        let mut all = Vec::new();
        for (file, moved) in texts.files.iter().filter(|(_, moved)| raw_names::places(&moved.now, name).next().is_some()) {
            let text = text_of(&moved.now);
            let parsed = Parsed::new(&text);
            for import in parsed.imports.iter() {
                let Some((alias, item)) = import.leaf.alias.as_ref().filter(|alias| text.plain(alias) == name).zip(import.leaf.path.last()) else { continue };
                if texts.target_at(file, &text.text, item.start).is_some_and(|item| uses.is_target(item, conv) == Same::Yes) {
                    let modules = modules_of(texts.ws, &parsed, file, alias.start);
                    all.push(Giver { file: file.clone(), now: place_in(&text.text, alias.start), before: before(moved, &text, import), modules });
                }
            }
        }
        if let Target::Indexed(item, ..) = target {
            all.extend(in_index(texts.ws, item, name, conv).into_iter().filter(|giver| !texts.files.contains_key(&giver.file)));
        }
        Self { texts, name, all }
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// The one that the name at `byte` of `file` goes by, whose text of now is `parsed`.
    pub fn of_name(&self, file: &str, parsed: &Parsed<'_>, byte: usize) -> By<'_> {
        let text = &parsed.text.text;
        let at = |import: &Import| {
            let place = import.leaf.alias.as_ref().map(|alias| place_in(text, alias.start));
            self.all.iter().find(|giver| giver.file == file && Some(giver.now) == place).map_or(By::Another, By::One)
        };
        let starts = |import: &Import, number: usize| import.leaf.path[..number].iter().map(|name| name.start).collect::<Vec<_>>();
        let mut path = parsed.path_before(byte);
        for import in parsed.imports.iter() {
            if import.leaf.alias.as_ref().is_some_and(|alias| alias.start == byte) {
                return at(import);
            }
            if let Some(number) = import.leaf.path.iter().position(|name| name.start == byte) {
                path = starts(import, number);
            }
        }
        if path.is_empty() {
            match parsed.closest_imports(self.name, byte).first() {
                Some(import) if import.leaf.alias.is_some() => return at(import),
                Some(import) => path = starts(import, import.leaf.path.len() - 1),
                None => {
                    let globs = |(scope, _): (usize, bool)| parsed.imports.iter().filter(move |import| import.leaf.is_glob && import.scope == scope);
                    let modules =
                        parsed.scopes_around(byte).into_iter().flat_map(globs).flat_map(|glob| self.modules_named(file, parsed, &starts(glob, glob.leaf.path.len()))).collect();
                    return self.in_modules(modules);
                }
            }
        }
        self.in_modules(self.modules_named(file, parsed, &path))
    }

    /// The one in one of `modules`, or the only one: a module can have the name from another one.
    fn in_modules(&self, modules: Vec<String>) -> By<'_> {
        let there = self.all.iter().find(|giver| giver.modules.iter().any(|module| modules.contains(module)));
        there.or_else(|| self.all.first().filter(|_| self.all.len() == 1)).map_or(By::Unknown, By::One)
    }

    /// The paths of the module that the path of the names at `path` leads to in `file`, one for each crate that has the file.
    fn modules_named(&self, file: &str, parsed: &Parsed<'_>, path: &[usize]) -> Vec<String> {
        let text = &parsed.text.text;
        let word = |start: usize| raw_names::token_at(text, start).map_or("", |word| &text[word]);
        let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return Vec::new() };
        if path.iter().all(|&name| matches!(word(name), "self" | "super" | "crate")) {
            let around = parsed.modules_around(self.texts.ws, file, first).into_iter();
            return around.filter_map(|around| path.iter().try_fold(around, |from, &name| step(&from, word(name)))).collect();
        }
        match self.texts.target_at(file, text, last) {
            Some(Ok(module)) => vec![self.texts.ws.full_path(&module).into_owned()],
            _ => Vec::new(),
        }
    }
}

/// The paths of the module that has a name by the `use` at `byte` of `file`.
fn modules_of(ws: &WorkspaceIndex, parsed: &Parsed<'_>, file: &str, byte: usize) -> Vec<String> {
    let is_in_block = parsed.scopes_around(byte).first().is_some_and(|(_, is_module)| !is_module);
    if is_in_block {
        Vec::new()
    } else {
        parsed.modules_around(ws, file, byte)
    }
}

/// The other names by which the item `target` is used: at `places` of the indexed texts, and by a `use … as` in a file that has another text
/// now and that `is_about` takes.
pub(super) fn other_names(texts: Texts<'_>, target: &Target<'_>, is_about: impl Fn(&str) -> bool, conv: &mut PositionConverter) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut uses: BTreeMap<&str, Vec<Place>> = BTreeMap::new();
    if let Target::Indexed(_, places, _) = target {
        places.iter().for_each(|(file, place)| uses.entry(file).or_default().push(*place));
    }
    for (file, places) in uses {
        let Some(text) = conv.text_of(file) else { continue };
        let lines: Vec<&str> = text.lines().collect();
        for (line, character) in places {
            let of_line = lines.get(line as usize).copied().unwrap_or_default();
            found.extend(raw_names::token_at(of_line, byte_of(of_line, character)).map(|word| raw_names::of_token(&of_line[word]).to_string()));
        }
    }
    for (file, moved) in texts.files.iter().filter(|(file, _)| is_about(file)) {
        found.extend(names_given(texts, target, (file, &moved.now), conv));
    }
    found.retain(|name| name != "_" && !is_keyword(name));
    found
}

/// The names that a `use … as` in the texts that were indexed gives `item`, used there or not.
pub(super) fn names_in_index(ws: &WorkspaceIndex, item: &ResolvedDefinition<'_>, conv: &mut PositionConverter) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (file, uses) in uses_in_index(ws, item) {
        let Some(text) = conv.text_of(&file) else { continue };
        let lines: Vec<&str> = text.lines().collect();
        // Most files have no such `use`, and only one that can is parsed.
        let is_given_another = |&(line, col): &(u32, u32)| {
            let of_line = lines.get(line as usize - 1).copied().unwrap_or_default();
            let rest = raw_names::token_at(of_line, byte_of_col(of_line, col)).map_or("", |word| of_line[word.end..].trim_start());
            rest.is_empty() || rest.starts_with("as") || rest.starts_with('/')
        };
        if !uses.iter().any(is_given_another) {
            continue;
        }
        let text = text_of(&text);
        let parsed = Parsed::new(&text);
        let given = parsed.imports.iter().filter(|import| import.leaf.path.last().is_some_and(|item| uses.contains(&text.place_of(item.start))));
        found.extend(given.filter_map(|import| import.leaf.alias.as_ref()).map(|alias| text.plain(alias).to_string()));
    }
    found.retain(|name| name != "_" && !is_keyword(name));
    found
}

/// The names that the `use … as` in `text`, the file `file`, give the item `target`.
pub(super) fn names_given(texts: Texts<'_>, target: &Target<'_>, (file, text): (&str, &str), conv: &mut PositionConverter) -> Vec<String> {
    let (uses, text) = (Uses { texts, name: "", target }, text_of(text));
    let mut found = Vec::new();
    for import in Parsed::new(&text).imports.iter() {
        let Some((alias, item)) = import.leaf.alias.as_ref().zip(import.leaf.path.last()) else { continue };
        let named = texts.target_at(file, &text.text, item.start).or_else(|| texts.named_through(file, &text.text, item.start));
        if named.is_some_and(|item| uses.is_target(item, conv) == Same::Yes) {
            found.push(text.plain(alias).to_string());
        }
    }
    found.retain(|name| name != "_" && !is_keyword(name));
    found
}

/// Where the workspace uses `item`, by the file: each line and column from 1.
fn uses_in_index(ws: &WorkspaceIndex, item: &ResolvedDefinition<'_>) -> BTreeMap<String, HashSet<(u32, u32)>> {
    let mut uses: BTreeMap<String, HashSet<(u32, u32)>> = BTreeMap::new();
    for r in ws.references_of_item(item) {
        let path = r.resolved_path();
        if let Some(file) = path.to_str().filter(|_| !ws.is_external_path(&path)) {
            uses.entry(file.to_string()).or_default().insert((r.span.start_line(), r.span.start_col()));
        }
    }
    uses
}

/// Those in the texts that were indexed.
fn in_index(ws: &WorkspaceIndex, item: &ResolvedDefinition<'_>, name: &str, conv: &mut PositionConverter) -> Vec<Giver> {
    let mut found = Vec::new();
    for (file, uses) in uses_in_index(ws, item) {
        let Some(text) = conv.text_of(&file).filter(|text| raw_names::places(text, name).next().is_some()) else { continue };
        let text = text_of(&text);
        let parsed = Parsed::new(&text);
        let given = |import: &Import| {
            let alias = import.leaf.alias.as_ref().filter(|alias| text.plain(alias) == name)?;
            let place = place_in(&text.text, alias.start);
            let giver = || Giver { file: file.clone(), now: place, before: Some(place), modules: modules_of(ws, &parsed, &file, alias.start) };
            uses.contains(&text.place_of(import.leaf.path.last()?.start)).then(giver)
        };
        found.extend(parsed.imports.iter().filter_map(given));
    }
    found
}

/// Where the indexed text of a file has the name that `import` gives in `text`, its text of now: there, or in a `use` of the same item in
/// the same module, on a line that is gone.
pub(super) fn before(moved: &Moved, text: &Text, import: &Import) -> Option<Place> {
    let (alias, item) = (import.leaf.alias.as_ref()?, import.leaf.path.last()?);
    let indexed = text_of(&moved.indexed);
    let parsed = Parsed::new(&indexed);
    let same_name = |import: &&Import| import.leaf.alias.as_ref().is_some_and(|of| indexed.plain(of) == text.plain(alias));
    let place = |import: &Import| Some(place_in(&indexed.text, import.leaf.alias.as_ref()?.start));
    let there = moved.name_before(place_in(&text.text, alias.start)).map(|(start, _)| start);
    let modules = Parsed::new(text).modules_in_text(alias.start);
    let of_item = |import: &&Import| {
        let is_item = import.leaf.path.last().is_some_and(|of| indexed.plain(of) == text.plain(item));
        is_item && parsed.modules_in_text(import.leaf.path[0].start) == modules
    };
    let mut all = parsed.imports.iter().filter(same_name);
    let gone = || parsed.imports.iter().filter(same_name).filter(of_item).filter_map(place).find(|place| moved.line_now(place.0).is_none());
    there.filter(|there| all.any(|import| place(import) == Some(*there))).or_else(gone)
}
