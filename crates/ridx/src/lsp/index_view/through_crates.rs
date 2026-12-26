/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Names in the text of one crate that lead into another one which has new text, too. Their own crate has the names of that as they were indexed, so
//! it is asked in the other crate what the path stands for.

use super::givers::text_of;
use super::target::Item;
use super::typed::{is_member, Texts};
use crate::live::NameTarget;
use crate::lsp::editing::alias_names::{Import, Parsed};
use crate::lsp::navigation::declared::{field_of, header_of, item_in};
use crate::lsp::navigation::live_db_for;
use ridx_format::{raw_names, DefKind};
use ridx_syntax::{SyntaxKind as K, SyntaxTree};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

/// How many imports lead from one to the next.
const MAX_HOPS: usize = 4;

/// The other crates that have new text, by the names that a crate has for them, each with the files of it that have some.
pub(super) type Beside = BTreeMap<String, Vec<String>>;

/// The names of a file that its crate does not know.
pub(super) struct Through<'t, 'a> {
    pub texts: Texts<'a>,
    pub file: &'t str,
    pub parsed: Parsed<'t>,
    pub beside: &'t Beside,
    /// What was asked, by the crate and the path in it.
    known: RefCell<HashMap<(String, String), Option<Item<'a>>>>,
}

impl<'a> Texts<'a> {
    /// The crates with new text that the one with `file` uses.
    pub fn crates_beside(&self, file: &str) -> Beside {
        let files: Vec<&String> = self.files.keys().filter(|known| *known != file).collect();
        if files.is_empty() {
            return Beside::new();
        }
        live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).used_by(self.ws, file, &files, Some(self.now))
    }

    /// What the name at the byte `at` of `text`, the file `file`, stands for in one of them.
    pub fn named_through(&self, file: &str, text: &str, at: usize) -> Option<Item<'a>> {
        let beside = self.crates_beside(file);
        if beside.is_empty() {
            return None;
        }
        let is_behind_dot = is_member(text, at);
        let text = text_of(text);
        let through = Through::new(*self, file, Parsed::new(&text), &beside);
        if is_behind_dot {
            through.member(at)
        } else {
            through.item(at)
        }
    }
}

impl<'t, 'a> Through<'t, 'a> {
    pub fn new(texts: Texts<'a>, file: &'t str, parsed: Parsed<'t>, beside: &'t Beside) -> Self {
        Self { texts, file, parsed, beside, known: RefCell::default() }
    }

    /// What the name at the byte `at` stands for in another crate.
    pub fn item(&self, at: usize) -> Option<Item<'a>> {
        let (mut paths, (names, start)) = (Vec::new(), self.names_to(at));
        self.add_paths(&names, start, MAX_HOPS, &mut paths);
        let ask = |(name, path): &(String, String)| {
            let target = live_db_for(self.texts.ws).lock().unwrap_or_else(|e| e.into_inner()).target_of_path(self.texts.ws, &self.beside[name][0], path, Some(self.texts.now));
            self.texts.known_target(target?)
        };
        paths.into_iter().find_map(|path| {
            let known = self.known.borrow().get(&path).cloned();
            known.unwrap_or_else(|| {
                let item = ask(&path);
                self.known.borrow_mut().insert(path, item.clone());
                item
            })
        })
    }

    /// The name at the byte `at` with those in front of it, in the braces of a `use` too, and the byte that the first starts at.
    fn names_to(&self, at: usize) -> (Vec<&'t str>, usize) {
        let text = self.parsed.text;
        let of_import = |import: &'_ Import| {
            let last = import.leaf.path.iter().position(|name| name.start == at)?;
            Some((import.leaf.path[..=last].iter().map(|name| text.plain(name)).collect(), import.leaf.path[0].start))
        };
        let of_code = || {
            let starts: Vec<usize> = self.parsed.path_before(at).into_iter().chain([at]).collect();
            (starts.iter().filter_map(|&start| raw_names::token_at(&text.text, start)).map(|name| text.plain(&name)).collect(), starts[0])
        };
        self.parsed.imports.iter().find_map(of_import).unwrap_or_else(of_code)
    }

    /// Adds to `found` the crates and the paths in them that `names`, a path that starts at the byte `at`, is short for.
    fn add_paths(&self, names: &[&'t str], at: usize, hops: usize, found: &mut Vec<(String, String)>) {
        let Some((first, rest)) = names.split_first().filter(|(first, _)| !matches!(**first, "crate" | "self" | "super" | "Self")) else { return };
        // `::one` is the crate, whatever has the name here.
        let is_crate = self.parsed.text.text[..at].trim_end().ends_with("::");
        let mut longer = if is_crate { Vec::new() } else { self.imports_of(first, at) };
        // As is `use one;`.
        longer.retain(|(path, _)| path != &[*first]);
        let is_free = || is_crate || !self.parsed.is_declared_around(first, at);
        if longer.is_empty() && self.beside.contains_key(*first) && !rest.is_empty() && is_free() {
            return found.push((first.to_string(), rest.join("::")));
        }
        if hops == 0 || is_crate {
            return;
        }
        longer.iter_mut().for_each(|(path, _)| path.extend(rest));
        if longer.is_empty() {
            for (scope, _) in self.parsed.scopes_around(at) {
                let globs = self.parsed.imports.iter().filter(|import| import.scope == scope && import.leaf.is_glob && !import.leaf.path.is_empty());
                longer.extend(globs.map(|import| ([self.path_of(import).as_slice(), names].concat(), import.leaf.path[0].start)));
            }
        }
        for (names, at) in longer {
            self.add_paths(&names, at, hops - 1, found);
        }
    }

    /// The paths of the imports that give the name `name` at the byte `at`, and where each starts.
    fn imports_of(&self, name: &str, at: usize) -> Vec<(Vec<&'t str>, usize)> {
        let found = self.parsed.closest_imports(name, at);
        if !found.is_empty() {
            return found.into_iter().map(|import| (self.path_of(import), import.leaf.path[0].start)).collect();
        }
        // `use one::fresh::{self};` gives `fresh`.
        let is_self = |import: &&Import| import.leaf.alias.is_none() && matches!(&import.leaf.path[..], [.., last] if self.parsed.text.plain(last) == "self");
        let modules = self.parsed.scopes_around(at).into_iter().flat_map(|(scope, _)| self.parsed.imports.iter().filter(move |import| import.scope == scope).filter(is_self));
        modules.map(|import| (self.path_of(import), import.leaf.path[0].start)).filter(|(path, _)| path.last() == Some(&name)).take(1).collect()
    }

    /// The path of the item that `import` brings in: `one::fresh` of `one::fresh::{self}`.
    fn path_of(&self, import: &Import) -> Vec<&'t str> {
        let mut path: Vec<&str> = import.leaf.path.iter().map(|name| self.parsed.text.plain(name)).collect();
        if path.len() > 1 && path.last() == Some(&"self") {
            path.pop();
        }
        path
    }

    /// The field or the function that the name at the byte `at`, behind a dot, stands for: one that new text gives the type in front.
    pub fn member(&self, at: usize) -> Option<Item<'a>> {
        let (tree, text) = (&self.parsed.tree, &self.parsed.text.text);
        let around = tree.ancestors(tree.covering(at)).find(|&node| matches!(tree.kind(node), K::MethodCallExpr | K::FieldExpr))?;
        let receiver = tree.range(tree.children(around).next()?);
        let name = raw_names::of_token(&text[raw_names::token_at(text, at)?]);
        let live = live_db_for(self.texts.ws);
        let ty = live.lock().unwrap_or_else(|e| e.into_inner()).type_with_places(self.texts.ws, self.file, receiver, Some(self.texts.now))?;
        let of = name_of_type(&ty.display);
        // Another crate can have a type of this name, too. The type itself comes before those that it is made of: `one::Task<two::Task>`.
        let mut types = ty.defs.into_iter().filter_map(|place| self.texts.known_target(NameTarget { indexed: None, place: Some(place) }));
        let own = types.find(|item| self.texts.name_of(item).is_some_and(|name| name == of))?;
        let is_it = |item: &Item<'a>| self.is_same(&own, item);
        let files: BTreeSet<&String> = self.beside.values().flatten().collect();
        let texts = files.into_iter().filter_map(|file| Some((file, &self.texts.files.get(file)?.now)));
        let mut found = texts.flat_map(|(file, text)| {
            let members = members_of(&ridx_syntax::parse(text), of, name).into_iter();
            members.filter(|&(ty, _)| self.texts.named_at(file, text, ty).as_ref().is_some_and(is_it)).map(move |(_, at)| (file, at)).collect::<Vec<_>>()
        });
        // `impl Task<u8>` and `impl Task<u16>` can both have it.
        let (file, at) = found.next().filter(|_| found.next().is_none())?;
        self.texts.declaration(file, at)
    }

    fn is_same(&self, one: &Item<'a>, other: &Item<'a>) -> bool {
        match (one, other) {
            (Ok(one), Ok(other)) => one.kind == other.kind && self.texts.ws.full_path(one) == self.texts.ws.full_path(other),
            (Err(one), Err(other)) => one == other,
            _ => false,
        }
    }
}

/// Where a text has the function or the field `name` of a type `of`: the bytes that the names of the type and of the member start at.
fn members_of(tree: &SyntaxTree<'_>, of: &str, name: &str) -> Vec<(usize, usize)> {
    let is_named = |bytes: &Range<usize>, name: &str| raw_names::is_token_of(&tree.src[bytes.clone()], name);
    let member = |node| match tree.kind(node) {
        K::Impl => {
            let (ty, _) = header_of(tree, node).filter(|(ty, _)| is_named(ty, of))?;
            Some((ty.start, item_in(tree, node, (DefKind::AssocFn, name))?.start))
        }
        K::Struct => {
            let own = tree.range(tree.child(node, K::Name)?);
            Some((own.start, field_of(tree, own.start, name).filter(|_| is_named(&own, of))?.start))
        }
        _ => None,
    };
    tree.descendants(tree.root()).filter_map(member).collect()
}

/// The name of the type that has the members: `Task` for `&mut Box<Task>`.
fn name_of_type(shown: &str) -> &str {
    let mut shown = shown.trim();
    loop {
        shown = shown.trim_start_matches('&').trim_start();
        shown = shown.strip_prefix("mut ").unwrap_or(shown);
        let (path, arguments) = shown.split_once('<').unwrap_or((shown, ""));
        let name = path.trim_end_matches('>').rsplit("::").next().unwrap_or(path).trim();
        if !matches!(name, "Box" | "Rc" | "Arc") {
            return name;
        }
        shown = arguments;
    }
}

#[cfg(test)]
mod tests {
    use super::{members_of, name_of_type};

    #[test]
    fn the_member_of_a_type() {
        let text = "struct Task { left: u8 }\nstruct List<T> { left: T, own: u8 }\nimpl<T> List<T> { fn step() {} }\nimpl Work for &one::Task { fn step() {} }\n";
        let tree = ridx_syntax::parse(text);
        let line = |at: usize| text[..at].matches('\n').count();
        let found = |of: &str, name: &str| members_of(&tree, of, name).into_iter().map(|(ty, at)| (line(ty), line(at))).collect::<Vec<_>>();
        assert_eq!([found("Task", "left"), found("List", "left"), found("List", "own")], [[(0, 0)], [(1, 1)], [(1, 1)]]);
        assert_eq!([found("Task", "step"), found("List", "step")], [[(3, 3)], [(2, 2)]]);
        assert!(found("Task", "own").is_empty() && found("Other", "step").is_empty());
    }

    #[test]
    fn the_type_that_has_the_members() {
        for (shown, name) in [("Task", "Task"), ("&mut Task", "Task"), ("&Box<Task>", "Task"), ("Arc<Rc<List<Task>>>", "List"), ("one::Task<u8, u16>", "Task"), ("&&str", "str")] {
            assert_eq!(name_of_type(shown), name, "{shown}");
        }
    }
}
