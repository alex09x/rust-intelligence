/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! By which `use … as` a place has its name, when several give the same name to one item. A name leads to the `use` of the block or the
//! module around it, a path to one of the module before the name, and an import goes on from there.

use super::alias_names::{not_given, Import, Parsed};
use crate::overlay::macro_args::Argument;
use crate::overlay::DocumentOverlay;
use ridx_format::{raw_names, WorkspaceIndex, Written};
use ridx_syntax::SyntaxKind;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

/// A byte of one of the files.
type Place = (usize, usize);

pub(super) struct Scopes<'a, 't> {
    ws: &'a WorkspaceIndex,
    files: &'a [Parsed<'t>],
    name: &'a str,
    /// Every use of the item, and what it is written with.
    known: &'a HashMap<Place, Written>,
    /// The places of the name behind `as`.
    given: Vec<Place>,
    /// The modules in the files, each by its start, with their paths. A file can be a module of several crates.
    modules: Vec<(String, Place)>,
    /// Which of `given` hold in a scope.
    found: RefCell<HashMap<Place, BTreeSet<usize>>>,
}

impl<'a, 't> Scopes<'a, 't> {
    pub(super) fn new(ws: &'a WorkspaceIndex, files: &'a [Parsed<'t>], name: &'a str, known: &'a HashMap<Place, Written>) -> Self {
        let mut scopes = Self { ws, files, name, known, given: Vec::new(), modules: Vec::new(), found: RefCell::default() };
        for (number, file) in files.iter().enumerate() {
            let names_it = |import: &&Import| import.leaf.alias.as_ref().is_some_and(|alias| file.text.plain(alias) == name);
            let of_item = file.imports.iter().filter(names_it).filter(|import| import.leaf.path.last().is_some_and(|item| known.contains_key(&(number, item.start))));
            scopes.given.extend(of_item.filter_map(|import| Some((number, import.leaf.alias.as_ref()?.start))));
        }
        scopes
    }

    /// The places of the name that is at `start`, with the `use` that gives it.
    pub(super) fn places_of(mut self, start: Place) -> Result<HashSet<Place>, String> {
        let name = self.name;
        let named: Vec<Place> = self.known.iter().filter(|(&place, &written)| written == Written::OtherName && self.has_name(place)).map(|(&place, _)| place).collect();
        self.modules = self.modules_by_path();
        let mut of_these = BTreeSet::from([0]);
        let mut places: HashSet<Place> = match self.given.as_slice() {
            [] => return Err(not_given(name)),
            [only] => named.into_iter().chain([*only]).collect(),
            _ => {
                let at_start = match self.given.iter().position(|&given| given == start) {
                    Some(number) => BTreeSet::from([number]),
                    None => self.of_place(start),
                };
                of_these = at_start;
                let all: Vec<(Place, BTreeSet<usize>)> = named.into_iter().map(|place| (place, self.of_place(place))).collect();
                // A place can have the name by two of them, under different `#[cfg]`s.
                while let Some((_, more)) = all.iter().find(|(_, by)| !by.is_disjoint(&of_these) && !by.is_subset(&of_these)) {
                    of_these.extend(more);
                }
                let unknown = all.iter().find(|(_, by)| by.is_empty()).map(|&(place, _)| place).or_else(|| of_these.is_empty().then_some(start));
                if let Some((number, byte)) = unknown {
                    let text = self.files[number].text;
                    let (line, _) = text.place_of(byte);
                    return Err(format!("Cannot rename `{name}`: several `use … as {name}` give this name, and it cannot be told which one line {line} of {} goes by", text.file));
                }
                let uses = all.into_iter().filter(|(_, by)| by.is_subset(&of_these)).map(|(place, _)| place);
                uses.chain(of_these.iter().map(|&number| self.given[number])).collect()
            }
        };
        places.extend(self.beyond_the_index(&places, &of_these));
        Ok(places)
    }

    fn has_name(&self, (number, byte): Place) -> bool {
        let text = self.files[number].text;
        raw_names::token_at(&text.text, byte).is_some_and(|name| name.start == byte && text.plain(&name) == self.name)
    }

    /// The import that has the path name at `byte`, and which name of it that is.
    fn import_at(&self, (number, byte): Place) -> Option<(&Import, usize)> {
        self.files[number].imports.iter().find_map(|import| Some((import, import.leaf.path.iter().position(|name| name.start == byte)?)))
    }

    fn of_place(&self, place: Place) -> BTreeSet<usize> {
        if let Some((import, at)) = self.import_at(place) {
            return self.of_path(place.0, import, at);
        }
        match self.files[place.0].path_before(place.1) {
            before if before.is_empty() => self.of_name(place),
            before => self.of_module(place.0, &before),
        }
    }

    /// By which ones the name number `at` in the path of `import` is there.
    fn of_path(&self, number: usize, import: &Import, at: usize) -> BTreeSet<usize> {
        let before: Vec<usize> = import.leaf.path[..at].iter().map(|name| name.start).collect();
        match before.is_empty() {
            true => self.of_name((number, import.leaf.path[at].start)),
            false => self.of_module(number, &before),
        }
    }

    /// Of a name with nothing in front: by the first block around it that a `use` brings the name into, or by the module.
    fn of_name(&self, (number, byte): Place) -> BTreeSet<usize> {
        for (scope, is_module) in self.files[number].scopes_around(byte) {
            let by = self.of_scope((number, scope));
            if is_module || !by.is_empty() || self.imports_in((number, scope)).any(|import| self.brings_in(number, import)) {
                return by;
            }
        }
        BTreeSet::new()
    }

    fn imports_in(&self, (number, scope): Place) -> impl Iterator<Item = &Import> {
        self.files[number].imports.iter().filter(move |import| import.scope == scope)
    }

    fn brings_in(&self, number: usize, import: &Import) -> bool {
        import.name().is_some_and(|name| self.files[number].text.plain(name) == self.name)
    }

    fn of_scope(&self, scope: Place) -> BTreeSet<usize> {
        if let Some(known) = self.found.borrow().get(&scope) {
            return known.clone();
        }
        // Two modules can bring in all of each other.
        self.found.borrow_mut().insert(scope, BTreeSet::new());
        let number = scope.0;
        let mut found = BTreeSet::new();
        for import in self.imports_in(scope).filter(|import| self.brings_in(number, import)) {
            match &import.leaf.alias {
                Some(alias) => found.extend(self.given.iter().position(|&given| given == (number, alias.start))),
                None => found.extend(self.of_path(number, import, import.leaf.path.len() - 1)),
            }
        }
        if found.is_empty() {
            for glob in self.imports_in(scope).filter(|import| import.leaf.is_glob) {
                let module: Vec<usize> = glob.leaf.path.iter().map(|name| name.start).collect();
                found.extend(self.of_module(number, &module));
            }
        }
        self.found.borrow_mut().insert(scope, found.clone());
        found
    }

    /// By which ones the module has the name that the path with its names at `path` leads to.
    fn of_module(&self, number: usize, path: &[usize]) -> BTreeSet<usize> {
        let text = self.files[number].text;
        let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return BTreeSet::new() };
        let (line, col) = text.place_of(last);
        let paths = match self.ws.module_named_at(&text.file, line, col) {
            Some(path) => vec![path],
            // The index has nothing for `crate`, `self` and `super` in front of a name.
            None => {
                let around = self.files[number].scopes_around(first).last().map_or(0, |&(module, _)| module);
                let around = self.modules.iter().filter(|(_, module)| *module == (number, around)).map(|(path, _)| path.clone());
                let word = |start: usize| raw_names::token_at(&text.text, start).map_or("", |name| &text.text[name]);
                around.filter_map(|around| path.iter().try_fold(around, |from, &name| step(&from, word(name)))).collect()
            }
        };
        self.modules.iter().filter(|(path, _)| paths.contains(path)).flat_map(|&(_, scope)| self.of_scope(scope)).collect()
    }

    fn modules_by_path(&self) -> Vec<(String, Place)> {
        let mut modules = Vec::new();
        for (number, file) in self.files.iter().enumerate() {
            let tree = &file.tree;
            let paths: Vec<String> = self.ws.module_paths_of_file(&file.text.file).into_iter().map(|(path, _)| path).collect();
            let mut inline = vec![(tree.root(), 0, String::new())];
            while let Some((list, start, below)) = inline.pop() {
                modules.extend(paths.iter().map(|path| (format!("{path}{below}"), (number, start))));
                for module in tree.children(list).filter(|&item| tree.kind(item) == SyntaxKind::Module) {
                    if let Some((items, name)) = tree.child(module, SyntaxKind::ItemList).zip(tree.child(module, SyntaxKind::Name)) {
                        inline.push((items, tree.range(items).start, format!("{below}::{}", file.text.plain(&tree.range(name)))));
                    }
                }
            }
        }
        modules
    }

    /// The name in code that the index does not have: behind a `#[cfg]` that is off, in the body of a macro or in an attribute. It is the same
    /// one where the closest `use` of the name is one of `places`, or the module in front has it by one of `of_these`.
    fn beyond_the_index(&self, places: &HashSet<Place>, of_these: &BTreeSet<usize>) -> Vec<Place> {
        let mut more = Vec::new();
        for (number, file) in self.files.iter().enumerate() {
            let readers = self.ws.resolved_reader_file_ids(&file.text.file);
            let is_given = |import: &Import| import.name().is_some_and(|name| places.contains(&(number, name.start)));
            let is_new = |&byte: &usize| !places.contains(&(number, byte)) && !self.ws.is_known_at(&readers, file.text.place_of(byte), self.name);
            let is_from_there = |path: &[usize]| {
                let by = self.of_module(number, path);
                !by.is_empty() && by.is_subset(of_these)
            };
            more.extend(file.same_name(self.name, is_given, is_from_there).into_iter().filter(is_new).map(|byte| (number, byte)));
        }
        more
    }
}

/// The path of the module that the keyword `word` leads to from the one at `from`.
pub(in crate::lsp) fn step(from: &str, word: &str) -> Option<String> {
    match word {
        "self" => Some(from.to_string()),
        "super" => from.rsplit_once("::").map(|(above, _)| above.to_string()),
        "crate" => from.split("::").next().map(str::to_string),
        _ => None,
    }
}

impl Parsed<'_> {
    /// The paths of the module around `byte` of `file`, one for each crate that has the file.
    pub fn modules_around(&self, ws: &WorkspaceIndex, file: &str, byte: usize) -> Vec<String> {
        let below = self.modules_in_text(byte);
        ws.module_paths_of_file(file).into_iter().map(|(path, _)| format!("{path}{below}")).collect()
    }

    /// The path of the module around `byte` from the one that the text is, as `::a::b`.
    pub fn modules_in_text(&self, byte: usize) -> String {
        let tree = &self.tree;
        let node = tree.covering(byte);
        let modules = std::iter::once(node).chain(tree.ancestors(node)).filter(|&node| tree.kind(node) == SyntaxKind::Module);
        // The name of a module is not in it.
        let is_in = |module: &_| tree.child(*module, SyntaxKind::ItemList).is_some_and(|items| tree.range(items).start < byte && byte < tree.range(items).end);
        let mut names: Vec<&str> = modules.filter(is_in).filter_map(|module| Some(self.text.plain(&tree.range(tree.child(module, SyntaxKind::Name)?)))).collect();
        names.reverse();
        names.iter().map(|name| format!("::{name}")).collect()
    }

    /// The places of `name`, as far as the text tells, where the closest `use` of it is one that `is_given` takes, with that `use`, and those
    /// with a path in front that `is_from_there` takes.
    pub(super) fn same_name(&self, name: &str, is_given: impl Fn(&Import) -> bool, is_from_there: impl Fn(&[usize]) -> bool) -> Vec<usize> {
        let text = self.text;
        let words: Vec<_> = self.tree.tokens_of(self.tree.root()).iter().filter(|token| !token.is_trivia()).map(|token| token.range()).collect();
        let word_at = |at: Option<usize>| at.and_then(|at| words.get(at)).map_or("", |word| &text.text[word.clone()]);
        let is_it = |&(at, word): &(usize, &std::ops::Range<usize>)| {
            if text.plain(word) != name {
                return false;
            }
            let is_another = match word_at(at.checked_sub(1)) {
                "." | "fn" | "struct" | "enum" | "union" | "trait" | "type" | "mod" | "const" | "static" | "let" | "macro_rules" => true,
                _ => word_at(Some(at + 1)) == ":" && word_at(Some(at + 2)) != ":",
            };
            let is_given_here = || self.closest_imports(name, word.start).iter().any(|import| is_given(import));
            match self.path_before(word.start) {
                _ if is_another => false,
                path if path.is_empty() => is_given_here() && !self.is_variable(word.start),
                path => is_from_there(&path),
            }
        };
        words.iter().enumerate().filter(is_it).map(|(_, word)| word.start).collect()
    }

    /// Whether the name at `byte` is that of a variable.
    fn is_variable(&self, byte: usize) -> bool {
        if !self.text.text[byte..].starts_with(|first: char| first.is_lowercase() || first == '_') {
            return false;
        }
        let read = || DocumentOverlay::new_with_provenance(String::new(), &self.text.file, 0, self.text.text.clone(), true);
        let (line, col) = self.text.place_of(byte);
        !self.document.get_or_init(read).local_binding_references(line, col, &|_: &Argument| true).is_empty()
    }

    /// Whether a block around `byte` or the module declares an item `name`.
    pub fn is_declared_around(&self, name: &str, byte: usize) -> bool {
        let scopes = self.scopes_around(byte);
        self.declared.iter().any(|(of, item)| scopes.iter().any(|(scope, _)| scope == of) && self.text.plain(item) == name)
    }

    /// The `use`s of `name` in the first block around `byte` that has one, or in the module. None where a block has an item of that name.
    pub fn closest_imports(&self, name: &str, byte: usize) -> Vec<&Import> {
        for (scope, _) in self.scopes_around(byte) {
            let brings_in = |import: &&Import| import.scope == scope && import.name().is_some_and(|own| self.text.plain(own) == name);
            let found: Vec<&Import> = self.imports.iter().filter(brings_in).collect();
            if !found.is_empty() || self.declared.iter().any(|(of, item)| *of == scope && self.text.plain(item) == name) {
                return found;
            }
        }
        Vec::new()
    }
}
