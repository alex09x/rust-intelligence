/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a name stands for in a crate that is known by its texts alone ([`TextCrates`]): the text around it, the modules of the crate and its imports
//! tell, and of what these lead to in a crate with an index that one is asked. What the texts do not tell for certain stays unknown.

use super::target::Item;
use super::text_crates::{Beside, TextCrates, Used};
use super::text_read::{Brought, Part};
use super::typed::Texts;
use crate::live::{LiveLocation, NameTarget};
use crate::lsp::editing::alias_names::{Parsed, ParsedText};
use crate::lsp::editing::test_code::{builds_at, Builds};
use crate::lsp::intelligence::auto_import::is_prelude_name;
use crate::lsp::navigation::declared::{header_of, is_declared_at};
use crate::lsp::navigation::live_db_for;
use crate::lsp::navigation::variable::places_in_tree;
use crate::overlay::DocumentOverlay;
use ridx_format::{raw_names, DefKind};
use ridx_syntax::{SyntaxKind as K, TokenKind};
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// What a path leads to.
#[derive(Clone, PartialEq)]
pub(super) enum Lead {
    /// A module: the number of the crate, and its own there.
    Module(usize, usize),
    /// What a text declares: the crate, the file, the byte of the name, and the kind but for a member of a type or a trait.
    Item(usize, String, usize, Option<K>),
    /// A path in a crate that has an index, by the root of that.
    Indexed(String, String),
    /// Something that no text tells: an import leads out of the workspace, or to what a macro makes.
    Elsewhere,
}

/// What a name can lead to, each with whether a configuration has something else or nothing there.
type Leads = Vec<(Lead, bool)>;

/// Whether one of `leads` is there in every configuration, so that nothing behind it is looked at.
fn is_settled(leads: &Leads) -> bool {
    leads.iter().any(|(_, is_conditional)| !is_conditional)
}

fn without_condition(leads: impl IntoIterator<Item = Lead>) -> Leads {
    leads.into_iter().map(|lead| (lead, false)).collect()
}

/// What is known of a name.
pub(super) enum Told<'a> {
    One(Item<'a>),
    /// It can be several things: another configuration can have something else there.
    Several,
    Nothing,
}

impl<'a> Told<'a> {
    pub fn one(self) -> Option<Item<'a>> {
        match self {
            Self::One(item) => Some(item),
            Self::Several | Self::Nothing => None,
        }
    }
}

/// What is known of a name in the builds of its crate.
pub(super) struct InBuilds<'a> {
    pub told: Told<'a>,
    /// Whether only the build with the tests has the code there.
    pub is_for_tests: bool,
    /// Where both have it: what it is without the tests and with them, when that is not the same. Only for a crate whose library the index has.
    pub each: Option<[Told<'a>; 2]>,
}

/// What can stand at a place.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Wanted {
    /// In a `use`.
    All,
    /// In front of `::`.
    Around,
    Type,
    Value,
    Macro,
}

impl Wanted {
    /// What the first of the names of a path can be.
    fn first_of<T>(names: &[T]) -> Self {
        if names.len() > 1 {
            Self::Around
        } else {
            Self::All
        }
    }

    fn at(parsed: &Parsed<'_>, at: usize) -> Self {
        let (tree, text) = (&parsed.tree, &parsed.text.text);
        let rest = raw_names::token_at(text, at).map_or("", |name| text[name.end..].trim_start());
        if rest.strip_prefix("::").is_some_and(|rest| !rest.trim_start().starts_with('<')) {
            return Self::Around;
        }
        if parsed.imports.iter().any(|import| import.leaf.path.iter().any(|name| name.start == at)) {
            return Self::All;
        }
        if rest.starts_with('!') && !rest.starts_with("!=") {
            return Self::Macro;
        }
        let node = tree.covering(at);
        let of = std::iter::once(node).chain(tree.ancestors(node)).find(|&node| !matches!(tree.kind(node), K::Name | K::PathSegment | K::Path));
        if of.is_some_and(|of| tree.kind(of).is_type()) {
            Self::Type
        } else {
            Self::Value
        }
    }

    fn takes(self, lead: &Lead) -> bool {
        let is_value = |kind: &K| matches!(kind, K::Fn | K::Const | K::Static);
        match (self, lead) {
            (_, Lead::Indexed(..) | Lead::Elsewhere) | (Self::All, _) => true,
            (Self::Macro, _) | (Self::Type | Self::Value, Lead::Module(..)) => false,
            (Self::Around | Self::Type, Lead::Item(.., Some(kind))) => !is_value(kind),
            _ => true,
        }
    }
}

/// Where a path is written.
#[derive(Clone, Copy)]
struct Place<'p> {
    krate: usize,
    module: usize,
    /// The starts of the blocks around it, and last that of the module.
    scopes: &'p [usize],
}

/// A module with a name in it: the crate, its number there, and the build that has the name, as [`Seen::is_with_tests`].
type Module = (usize, usize, Option<bool>);

/// `places` in one of the builds.
fn in_build(places: &[Module], is_with_tests: bool) -> Vec<Module> {
    places.iter().map(|&(krate, module, _)| (krate, module, Some(is_with_tests))).collect()
}

/// How many names are looked up for one. Where imports lead on more ways than that, nothing is certain.
const MOST: usize = 2_000;

/// A name, with the crate, the file, and the byte of the scope or the type that it is looked up in, and for what.
pub(super) type Way = (usize, String, usize, String, Wanted);

/// What types and traits have under a name, for code of a crate in one of its builds. Each with how many names were looked up for it, and how many were not.
pub(super) type Members = HashMap<(Way, usize, Option<bool>), (Vec<Lead>, usize, usize)>;

/// The names that are being looked up on the way to one: imports and types can lead in a circle.
#[derive(Default)]
struct Seen {
    on_way: HashSet<Way>,
    looked_up: usize,
    /// How many were not looked up, for they are under way.
    left: usize,
    /// The crate with the code that is asked about, and its build: with the tests, without them, or both.
    of: usize,
    is_with_tests: Option<bool>,
}

impl Seen {
    /// Whether the crate `krate` has what is in `builds`. `None` where a configuration does not.
    fn has(&self, krate: usize, builds: Builds) -> Option<bool> {
        // Another crate is the library.
        builds.has(if krate == self.of { self.is_with_tests } else { Some(false) })
    }

    /// Starts to look `name` up, unless that is under way.
    fn start(&mut self, (krate, file, at): (usize, &str, usize), name: &str, wanted: Wanted) -> Option<Way> {
        self.looked_up += 1;
        let way = (krate, file.to_string(), at, name.to_string(), wanted);
        let is_started = self.looked_up <= MOST && self.on_way.insert(way.clone());
        self.left += usize::from(!is_started);
        is_started.then_some(way)
    }
}

/// Looks names up in the texts.
pub(super) struct ByText<'a, 'c> {
    pub texts: Texts<'a>,
    pub of: &'c TextCrates,
}

impl<'a> ByText<'a, '_> {
    /// The text of `file`, parsed, which `kept` has for as long as it is needed.
    fn parsed<'k>(&self, file: &str, kept: &'k OnceCell<Arc<ParsedText>>) -> Option<Parsed<'k>> {
        let text = self.of.text(file)?;
        let of_question = self.texts.files.get(file).filter(|moved| moved.now == text);
        let parsed = || of_question.map_or_else(|| Arc::new(ParsedText::new(file, text)), |moved| moved.parsed(file));
        Some(kept.get_or_init(parsed).parsed())
    }

    /// What the names at the bytes `names` of `file` stand for, none of them behind a dot.
    pub fn items(&self, file: &str, names: &[usize]) -> Vec<Told<'a>> {
        self.items_in_builds(file, names).into_iter().map(|of| of.told).collect()
    }

    /// The same with what the builds have.
    pub fn items_in_builds(&self, file: &str, names: &[usize]) -> Vec<InBuilds<'a>> {
        let kept = OnceCell::new();
        let Some(parsed) = self.parsed(file, &kept) else { return names.iter().map(|_| InBuilds { told: Told::Nothing, is_for_tests: false, each: None }).collect() };
        let told = |&at: &usize| {
            let places = self.places_at(&parsed, at);
            let is_for_tests = !places.is_empty() && places.iter().all(|&(.., build)| build == Some(true));
            let told = self.item(&parsed, at, &places);
            // A unit without the tests tells of their code only what does not depend on that.
            let is_other_without = || {
                let leads = |places: &[Module]| self.leads(&parsed, at, Wanted::at(&parsed, at), places, &mut Seen::default());
                leads(&in_build(&places, false)) != leads(&places)
            };
            InBuilds {
                told: if is_for_tests && matches!(told, Told::Nothing) && is_other_without() { Told::Several } else { told },
                is_for_tests,
                each: self.in_each(&parsed, at, &places),
            }
        };
        names.iter().map(told).collect()
    }

    /// [`InBuilds::each`] of the names at the bytes `names` of `file`.
    pub fn items_in_each(&self, file: &str, names: &[usize]) -> Vec<Option<[Told<'a>; 2]>> {
        let kept = OnceCell::new();
        let Some(parsed) = self.parsed(file, &kept) else { return names.iter().map(|_| None).collect() };
        names.iter().map(|&at| self.in_each(&parsed, at, &self.places_at(&parsed, at))).collect()
    }

    /// The same of the name at the byte `at` in the modules `places`. Each name of its path can lead elsewhere in one of the builds.
    fn in_each(&self, parsed: &Parsed<'_>, at: usize, places: &[Module]) -> Option<[Told<'a>; 2]> {
        let file = &parsed.text.file;
        let is_shared = !places.is_empty() && places.iter().all(|(.., build)| build.is_none()) && self.of.beside(file) == Beside::Crate;
        if !is_shared || !parsed.names_to(at).0.iter().any(|name| self.of.is_by_build(file, name)) {
            return None;
        }
        let each = [false, true].map(|is_with_tests| self.item(parsed, at, &in_build(places, is_with_tests)));
        let is_other = match &each {
            [Told::One(one), Told::One(other)] => !self.is_same(one, other),
            [Told::Nothing, Told::Nothing] => false,
            _ => true,
        };
        is_other.then_some(each)
    }

    /// The modules that have the code at the byte `at`.
    fn places_at(&self, parsed: &Parsed<'_>, at: usize) -> Vec<Module> {
        let (file, own) = (&parsed.text.file, builds_at(&parsed.tree, at).only());
        let scope = parsed.scopes_around(parsed.names_to(at).1).last().map_or(0, |&(scope, _)| scope);
        self.of.modules_at(file, scope).map(|(krate, module)| (krate, module, own.or_else(|| self.of.build_of(krate, module)))).collect()
    }

    /// What the name at the byte `at` of `file` declares.
    pub fn declared(&self, file: &str, at: usize) -> Option<Item<'a>> {
        let text = self.of.text(file)?;
        let at = raw_names::token_at(text, at)?.start;
        if !is_declared_at(&ridx_syntax::parse(text), at) {
            return None;
        }
        let own = self.of.read(file)?.own.iter().find(|own| own.at == at && own.kind == K::Module);
        let module = own.and_then(|own| {
            let (krate, around) = self.of.modules_at(file, own.scope).next()?;
            let below = self.of.crates[krate].modules[around].below.get(&own.name)?;
            below.iter().find(|&&module| self.of.crates[krate].modules[module].at.is_none_or(|name| name == at)).map(|&module| Lead::Module(krate, module))
        });
        self.item_of(&module.unwrap_or_else(|| Lead::Item(0, file.to_string(), at, None)))
    }

    fn item(&self, parsed: &Parsed<'_>, at: usize, places: &[Module]) -> Told<'a> {
        // Not a word in a comment or a string.
        let token = ridx_syntax::token_at(&parsed.tree.tokens, at as u32).map(|token| parsed.tree.tokens[token].kind);
        if !matches!(token, Some(TokenKind::Ident | TokenKind::RawIdent)) {
            return Told::Nothing;
        }
        let wanted = Wanted::at(parsed, at);
        if wanted != Wanted::All && wanted != Wanted::Macro && parsed.path_before(at).is_empty() && self.can_be_variable(parsed, at) {
            if let Some(declared) = variable_at(parsed, at) {
                return self.item_of(&Lead::Item(0, parsed.text.file.clone(), declared, None)).map_or(Told::Nothing, Told::One);
            }
        }
        let mut seen = Seen::default();
        let mut leads = self.leads(parsed, at, wanted, places, &mut seen);
        if seen.looked_up > MOST {
            return Told::Several;
        }
        // A module and a function can have one name.
        if leads.iter().any(|(lead, _)| matches!(lead, Lead::Item(..) | Lead::Indexed(..))) {
            leads.retain(|(lead, _)| !matches!(lead, Lead::Module(..)));
        }
        if leads.iter().all(|(lead, _)| *lead == Lead::Elsewhere) {
            return Told::Nothing;
        }
        let mut items = leads.iter().map(|(lead, _)| self.item_of(lead));
        let Some(first) = items.next() else { return Told::Nothing };
        let is_other = |item: Option<Item<'a>>| !item.zip(first.as_ref()).is_some_and(|(item, first)| self.is_same(first, &item));
        if items.any(is_other) {
            return Told::Several;
        }
        let is_macro = matches!(&first, Some(Ok(def)) if def.kind == DefKind::Macro);
        first.filter(|_| wanted == Wanted::All || (wanted == Wanted::Macro) == is_macro).map_or(Told::Nothing, Told::One)
    }

    /// Whether the paths that the names at the bytes `names` of `file` are in lead to a crate outside the workspace, where no item of it is.
    pub fn are_outside(&self, file: &str, names: &[usize]) -> Vec<bool> {
        let kept = OnceCell::new();
        let Some(parsed) = self.parsed(file, &kept) else { return vec![false; names.len()] };
        let text = parsed.text;
        let is_outside = |at: usize| {
            let (names, start) = parsed.names_to(at);
            let names: Vec<String> = names.into_iter().map(str::to_string).collect();
            let scopes: Vec<usize> = parsed.scopes_around(start).into_iter().map(|(scope, _)| scope).collect();
            let is_of_crate = text.text[..start].trim_end().ends_with("::");
            let modules = self.places_at(&parsed, at);
            let is_it = |&(of, module, is_with_tests): &Module| {
                let mut seen = Seen { of, is_with_tests, ..Seen::default() };
                self.leads_outside(Place { krate: of, module, scopes: &scopes }, (&names, is_of_crate), &mut seen) && seen.looked_up <= MOST
            };
            !modules.is_empty() && modules.iter().all(is_it)
        };
        names.iter().map(|&at| is_outside(at)).collect()
    }

    /// Whether the path `names` from `place` leaves the workspace: with its first name, or from a module that it comes by, as `super::exit` where that has
    /// `use std::process::exit`.
    fn leads_outside(&self, place: Place<'_>, (names, is_of_crate): (&[String], bool), seen: &mut Seen) -> bool {
        let Some((first, rest)) = names.split_first() else { return false };
        if self.starts_outside(place, (first, is_of_crate), Wanted::first_of(names), seen) {
            return true;
        }
        rest.iter().enumerate().any(|(number, name)| {
            let modules = self.path(place, (&names[..=number], is_of_crate), Wanted::Around, seen);
            let mut is_it = |lead: &Lead| match *lead {
                Lead::Module(krate, module) => {
                    let scope = self.of.crates[krate].modules[module].scope;
                    self.is_outside_in((krate, module, scope), name, Wanted::first_of(&rest[number..]), seen) == Some(true)
                }
                _ => false,
            };
            !modules.is_empty() && modules.iter().all(|(lead, _)| is_it(lead))
        })
    }

    /// Whether the name `first`, which starts a path at `place`, stands for something outside the workspace.
    fn starts_outside(&self, place: Place<'_>, (first, is_of_crate): (&str, bool), wanted: Wanted, seen: &mut Seen) -> bool {
        let Place { krate, module, scopes } = place;
        // One of several things that it can be is enough.
        if self.path(place, (&[first.to_string()], is_of_crate), wanted, seen).iter().any(|(lead, _)| *lead != Lead::Elsewhere) {
            return false;
        }
        let scopes = if is_of_crate { &[] } else { scopes };
        let known = scopes.iter().find_map(|&scope| self.is_outside_in((krate, module, scope), first, wanted, seen));
        known.unwrap_or_else(|| self.is_crate_outside(krate, first) || !is_of_crate && is_prelude_name(first))
    }

    /// Whether code of the crate `krate` has the name `name` for a crate outside the workspace.
    fn is_crate_outside(&self, krate: usize, name: &str) -> bool {
        let own = &self.of.crates[krate];
        // `extern crate rustc_span;` in the root is for all modules, and no `Cargo.toml` names that one.
        let is_linked = || self.of.read(&own.modules[0].file).is_some_and(|read| read.linked.iter().any(|(given, of)| given == name && !own.names.contains_key(of)));
        own.outside.contains(name) || matches!(name, "std" | "core" | "alloc") || is_linked()
    }

    /// The same for the name `first` in a module, or in a block of it. `None` when nothing there has the name.
    fn is_outside_in(&self, (krate, module, scope): (usize, usize, usize), first: &str, wanted: Wanted, seen: &mut Seen) -> Option<bool> {
        if self.in_scope((krate, module, scope), first, wanted, seen).iter().any(|(lead, _)| *lead != Lead::Elsewhere) {
            return Some(false);
        }
        let file = &self.of.crates[krate].modules[module].file;
        let all = self.of.read(file).into_iter().flat_map(|read| &read.brought);
        let brought: Vec<&Brought> = all.filter(|import| import.scopes.first() == Some(&scope) && seen.has(krate, import.builds) != Some(false)).collect();
        let mut by_name = brought.iter().filter(|import| import.name.as_deref() == Some(first)).peekable();
        let way = seen.start((krate, file, scope), first, wanted)?;
        let found = if by_name.peek().is_some() {
            Some(by_name.all(|import| self.leads_outside(Place { krate, module, scopes: &import.scopes }, (&import.path, import.is_of_crate), seen)))
        } else {
            // What a `*` of a module of the workspace gives.
            brought.iter().filter(|import| import.name.is_none()).find_map(|import| {
                let leads = self.path(Place { krate, module, scopes: &import.scopes }, (&import.path, import.is_of_crate), Wanted::Around, seen);
                leads.into_iter().find_map(|(lead, _)| match lead {
                    Lead::Module(krate, module) => self.is_outside_in((krate, module, self.of.crates[krate].modules[module].scope), first, wanted, seen),
                    _ => None,
                })
            })
        };
        seen.on_way.remove(&way);
        found
    }

    fn can_be_variable(&self, parsed: &Parsed<'_>, at: usize) -> bool {
        let name = raw_names::token_at(&parsed.text.text, at).map(|name| parsed.text.plain(&name));
        name.zip(self.of.read(&parsed.text.file)).is_some_and(|(name, read)| read.can_bind(name))
    }

    pub fn is_same(&self, one: &Item<'_>, other: &Item<'_>) -> bool {
        match (one, other) {
            (Ok(one), Ok(other)) => self.texts.ws.is_same_declaration(one, other),
            (Err(one), Err(other)) => one == other,
            _ => false,
        }
    }

    /// What the name at the byte `at` leads to in the modules `places`.
    fn leads(&self, parsed: &Parsed<'_>, at: usize, wanted: Wanted, places: &[Module], seen: &mut Seen) -> Leads {
        let (names, start) = parsed.names_to(at);
        if let Some((_, rest)) = names.split_first().filter(|(first, _)| **first == "Self") {
            return self.along(self.around(parsed, start, places, seen), rest, wanted, seen);
        }
        let names: Vec<String> = names.into_iter().map(str::to_string).collect();
        let scopes: Vec<usize> = parsed.scopes_around(start).into_iter().map(|(scope, _)| scope).collect();
        let is_of_crate = parsed.text.text[..start].trim_end().ends_with("::");
        let of_module = |&(krate, module, is_with_tests): &Module| {
            (seen.of, seen.is_with_tests) = (krate, is_with_tests);
            self.path(Place { krate, module, scopes: &scopes }, (&names, is_of_crate), wanted, seen)
        };
        places.iter().flat_map(of_module).collect()
    }

    /// The type of the `impl` around the byte `at`, or the trait.
    fn around(&self, parsed: &Parsed<'_>, at: usize, places: &[Module], seen: &mut Seen) -> Leads {
        let tree = &parsed.tree;
        let node = tree.ancestors(tree.covering(at)).find(|&node| matches!(tree.kind(node), K::Impl | K::Trait | K::Struct | K::Enum | K::Union));
        let Some(node) = node else { return Vec::new() };
        if tree.kind(node) == K::Impl {
            // In the header it would be about itself.
            return header_of(tree, node).filter(|(ty, _)| ty.start != at).map_or_else(Vec::new, |(ty, _)| self.leads(parsed, ty.start, Wanted::Type, places, seen));
        }
        let name = tree.child(node, K::Name).map(|name| tree.range(name).start);
        let krate = self.of.modules_at(&parsed.text.file, 0).next().map(|(krate, _)| krate);
        without_condition(krate.zip(name).map(|(krate, name)| Lead::Item(krate, parsed.text.file.clone(), name, Some(tree.kind(node)))))
    }

    /// What the path `names` leads to from `place`. `is_of_crate`: it starts with `::`.
    fn path(&self, place: Place<'_>, (names, is_of_crate): (&[String], bool), wanted: Wanted, seen: &mut Seen) -> Leads {
        let Some((first, rest)) = names.split_first() else { return Vec::new() };
        let Place { krate, module, scopes } = place;
        let of_first = if rest.is_empty() { wanted } else { Wanted::Around };
        let leads = match first.as_str() {
            "crate" => without_condition([Lead::Module(krate, 0)]),
            "self" => without_condition([Lead::Module(krate, module)]),
            "super" => without_condition(self.up(krate, module)),
            _ if is_of_crate => without_condition(self.crate_named(krate, first)),
            _ => self.around_first((krate, module, scopes), first, of_first, seen),
        };
        self.along(leads, rest, wanted, seen)
    }

    /// What `first` leads to in the blocks around it and the module, or else as the name of a crate. Where a condition takes away what has the name, what is
    /// further out has it.
    fn around_first(&self, (krate, module, scopes): (usize, usize, &[usize]), first: &str, wanted: Wanted, seen: &mut Seen) -> Leads {
        let mut found = Leads::new();
        for &scope in scopes {
            found.extend(self.in_scope((krate, module, scope), first, wanted, seen));
            if is_settled(&found) {
                return found;
            }
        }
        let crates = self.crate_named(krate, first);
        // For one that is known that is no lead, and a name that is nowhere else is not asked for.
        if crates.is_empty() && !found.is_empty() && (self.is_crate_outside(krate, first) || is_prelude_name(first)) {
            found.push((Lead::Elsewhere, false));
        }
        found.extend(without_condition(crates));
        found
    }

    /// What `names` lead to from `leads`.
    fn along(&self, mut leads: Leads, names: &[impl AsRef<str>], wanted: Wanted, seen: &mut Seen) -> Leads {
        for (number, name) in names.iter().enumerate() {
            let wanted = if number + 1 == names.len() { wanted } else { Wanted::Around };
            let mut next = Leads::new();
            for (lead, is_conditional) in leads {
                next.extend(self.step(lead, name.as_ref(), wanted, seen).into_iter().map(|(lead, also)| (lead, is_conditional || also)));
            }
            leads = next;
        }
        leads
    }

    fn up(&self, krate: usize, module: usize) -> Option<Lead> {
        self.of.crates[krate].modules[module].up.map(|up| Lead::Module(krate, up))
    }

    /// The crate that code of `krate` has under `name`. It can be one outside the workspace too, where Cargo does not tell.
    fn crate_named(&self, krate: usize, name: &str) -> Vec<Lead> {
        let own = &self.of.crates[krate];
        let Some(used) = own.names.get(name) else { return Vec::new() };
        let lead = match used {
            Used::Indexed(root) => Lead::Indexed(root.clone(), String::new()),
            Used::ByText(number) => Lead::Module(*number, 0),
        };
        std::iter::once(lead).chain(own.outside.contains(name).then_some(Lead::Elsewhere)).collect()
    }

    fn step(&self, lead: Lead, name: &str, wanted: Wanted, seen: &mut Seen) -> Leads {
        let next = match lead {
            Lead::Module(krate, module) => match name {
                "self" => Some(lead),
                "super" => self.up(krate, module),
                _ => return self.in_scope((krate, module, self.of.crates[krate].modules[module].scope), name, wanted, seen),
            },
            Lead::Indexed(root, path) if path.is_empty() => Some(Lead::Indexed(root, name.to_string())),
            Lead::Indexed(root, path) => Some(Lead::Indexed(root, format!("{path}::{name}"))),
            Lead::Item(krate, file, at, kind) => return without_condition(self.members((krate, &file, at), kind, name, seen)),
            Lead::Elsewhere => Some(lead),
        };
        without_condition(next)
    }

    /// What `import` leads to. What is under way already is not told.
    fn led_to(&self, place: Place<'_>, import: &Brought, wanted: Wanted, seen: &mut Seen) -> Leads {
        let (left, is_conditional) = (seen.left, seen.has(place.krate, import.builds).is_none());
        let mut leads = self.path(place, (&import.path, import.is_of_crate), wanted, seen);
        // On the way to the name of a crate a `*` can lead back to itself.
        let is_crate = || import.path.first().is_some_and(|first| self.is_crate_outside(place.krate, first));
        if leads.is_empty() && (seen.left == left || is_crate()) {
            leads.push((Lead::Elsewhere, false));
        }
        leads.iter_mut().for_each(|(_, also)| *also |= is_conditional);
        leads
    }

    /// What the module, or a block in it, has under `name`: what it declares or brings in by that name, and what a `*` gives where nothing else has it. All that
    /// the configurations of the build can have there.
    fn in_scope(&self, (krate, module, scope): (usize, usize, usize), name: &str, wanted: Wanted, seen: &mut Seen) -> Leads {
        let own = &self.of.crates[krate].modules[module];
        let Some(read) = self.of.read(&own.file) else { return Vec::new() };
        let Some(way) = seen.start((krate, &own.file, scope), name, wanted) else { return Vec::new() };
        let mut found = Leads::new();
        let mut add =
            |lead: Lead, builds: Builds| found.extend(seen.has(krate, builds).map_or(Some(true), |has| has.then_some(false)).map(|is_conditional| (lead, is_conditional)));
        for item in read.own.iter().filter(|item| item.scope == scope && item.name == name && item.kind != K::Module) {
            add(Lead::Item(krate, own.file.clone(), item.at, Some(item.kind)), item.builds);
        }
        for &below in own.below.get(name).into_iter().flatten().filter(|_| scope == own.scope) {
            add(Lead::Module(krate, below), self.of.crates[krate].modules[below].builds);
        }
        let brought: Vec<&Brought> = read.brought.iter().filter(|import| import.scopes.first() == Some(&scope) && seen.has(krate, import.builds) != Some(false)).collect();
        for import in brought.iter().filter(|import| import.name.as_deref() == Some(name)) {
            found.extend(self.led_to(Place { krate, module, scopes: &import.scopes }, import, Wanted::All, seen));
        }
        found.retain(|(lead, _)| self.can_be(lead, wanted));
        if !is_settled(&found) {
            let mut can_be_elsewhere = false;
            for import in brought.iter().filter(|import| import.name.is_none()) {
                for (lead, is_conditional) in self.led_to(Place { krate, module, scopes: &import.scopes }, import, Wanted::Around, seen) {
                    // Whether that has the name is not known.
                    can_be_elsewhere |= lead == Lead::Elsewhere;
                    let given = if lead == Lead::Elsewhere { Vec::new() } else { self.step(lead, name, wanted, seen) };
                    let given = given.into_iter().filter(|(lead, _)| self.is_there(lead) && self.can_be(lead, wanted));
                    found.extend(given.map(|(lead, also)| (lead, is_conditional || also)));
                }
            }
            if can_be_elsewhere && !found.is_empty() {
                found.push((Lead::Elsewhere, true));
            }
        }
        seen.on_way.remove(&way);
        // No configuration has two things of one kind under a name.
        if found.iter().any(|(lead, is_conditional)| *lead != Lead::Elsewhere && !is_conditional) {
            found.retain(|(lead, _)| *lead != Lead::Elsewhere);
        }
        let mut each = Leads::new();
        for (lead, is_conditional) in found {
            match each.iter_mut().find(|(known, _)| *known == lead) {
                Some((_, known)) => *known &= is_conditional,
                None => each.push((lead, is_conditional)),
            }
        }
        each
    }

    /// Whether `lead` can stand where `wanted` is. In front of `::` a function with the name of its crate leaves that to the crate.
    fn can_be(&self, lead: &Lead, wanted: Wanted) -> bool {
        let is_value = || {
            let kind = self.item_of(lead).map(|item| item.map_or_else(|place| self.texts.new_at(place).kind, |def| def.kind));
            kind.is_some_and(|kind| matches!(kind, DefKind::Fn | DefKind::Const | DefKind::Static))
        };
        wanted.takes(lead) && !(matches!(lead, Lead::Indexed(..)) && matches!(wanted, Wanted::Around | Wanted::Type) && is_value())
    }

    /// Whether `name` is the macro of the standard library in `file`, and nothing in the workspace gives the name to another one.
    pub fn is_macro_of_std(&self, file: &str, name: &str) -> bool {
        let given_by = |lead: Lead| match lead {
            Lead::Module(krate, module) => {
                let read = self.of.read(&self.of.crates[krate].modules[module].file);
                read.is_some_and(|read| read.macros.contains(name) || read.brought.iter().any(|import| import.name.as_deref() == Some(name)))
            }
            Lead::Indexed(root, path) => self.target(&root, format!("{path}::{name}").trim_start_matches("::")).is_some(),
            Lead::Item(..) | Lead::Elsewhere => false,
        };
        let is_by_glob = || {
            let all = self.of.read(file).into_iter().flat_map(|read| &read.brought).filter(|import| import.name.is_none());
            let places = all.flat_map(|import| import.scopes.last().into_iter().flat_map(|&scope| self.of.modules_at(file, scope)).map(move |place| (import, place)));
            let mut leads = places.flat_map(|(import, (krate, module))| {
                let mut seen = Seen { of: krate, ..Seen::default() };
                self.path(Place { krate, module, scopes: &import.scopes }, (&import.path, import.is_of_crate), Wanted::Around, &mut seen)
            });
            leads.any(|(lead, _)| given_by(lead))
        };
        let is_linked = || {
            let links = |krate: usize| self.of.read(&self.of.crates[krate].modules[0].file).into_iter().flat_map(|read| &read.linked);
            self.of.crates_of(file).into_iter().flat_map(|krate| links(krate).flat_map(move |(_, of)| self.crate_named(krate, of))).any(given_by)
        };
        !self.of.is_other_macro(file, name) && !is_by_glob() && !is_linked()
    }

    /// Whether the crate of an index has something at the path of `lead`.
    fn is_there(&self, lead: &Lead) -> bool {
        !matches!(lead, Lead::Indexed(root, path) if self.target(root, path).is_none())
    }

    /// What a type or a trait that a text declares has under `name`: a variant, or an item of the trait or of an `impl`.
    fn members(&self, (krate, file, at): (usize, &str, usize), kind: Option<K>, name: &str, seen: &mut Seen) -> Vec<Lead> {
        let Some((kind, read)) = kind.zip(self.of.read(file)) else { return Vec::new() };
        let member = |file: &str, at: usize| Lead::Item(krate, file.to_string(), at, None);
        let named = |parts: &[Part]| parts.iter().find(|(own, _)| own == name).map(|&(_, at)| at);
        let part = read.parts.get(&at).and_then(|parts| named(parts));
        if kind == K::Trait || part.is_some() {
            return part.map(|part| member(file, part)).into_iter().collect();
        }
        let Some(ty) = self.of.text(file).and_then(|text| Some(raw_names::of_token(&text[raw_names::token_at(text, at)?]))) else { return Vec::new() };
        let Some(way) = seen.start((krate, file, at), name, Wanted::All) else { return Vec::new() };
        // On the way from another name less can be found.
        let asked = (seen.on_way.len() == 1).then(|| (way.clone(), seen.of, seen.is_with_tests));
        let known = || self.of.members.lock().unwrap_or_else(|e| e.into_inner()).get(asked.as_ref()?).cloned();
        if let Some((found, looked_up, left)) = known().filter(|(_, looked_up, _)| seen.looked_up + looked_up <= MOST) {
            seen.on_way.remove(&way);
            (seen.looked_up, seen.left) = (seen.looked_up + looked_up, seen.left + left);
            return found;
        }
        let before = (seen.looked_up, seen.left);
        let (mut own, mut of_traits) = (Vec::new(), Vec::new());
        // Each file once.
        for of in self.of.crates[krate].modules.iter().filter(|module| module.scope == 0).map(|module| &module.file) {
            let impls = self.of.read(of).into_iter().flat_map(|read| &read.impls).filter(|found| found.path.last().is_some_and(|last| last == ty));
            for (found, item) in impls.filter_map(|found| Some((found, named(&found.items)?))) {
                let modules = self.of.modules_at(of, found.scopes.last().copied().unwrap_or_default()).collect::<Vec<_>>();
                let places = modules.into_iter().map(|(krate, module)| Place { krate, module, scopes: &found.scopes });
                let mut leads = places.flat_map(|place| self.path(place, (&found.path, found.is_of_crate), Wanted::Type, seen));
                if leads.any(|(lead, _)| matches!(&lead, Lead::Item(_, of, start, _) if of == file && *start == at)) {
                    if found.is_of_trait { &mut of_traits } else { &mut own }.push(member(of, item));
                }
            }
        }
        seen.on_way.remove(&way);
        let found = if own.is_empty() { of_traits } else { own };
        if let Some(asked) = asked.filter(|_| seen.looked_up <= MOST) {
            let known = (found.clone(), seen.looked_up - before.0, seen.left - before.1);
            self.of.members.lock().unwrap_or_else(|e| e.into_inner()).insert(asked, known);
        }
        found
    }

    /// What `path` stands for in the crate with an index that has the root `root`.
    fn target(&self, root: &str, path: &str) -> Option<NameTarget> {
        let of = (root.to_string(), path.to_string());
        let known = self.of.known.lock().unwrap_or_else(|e| e.into_inner()).get(&of).cloned();
        known.unwrap_or_else(|| {
            let ws = self.texts.ws;
            let asked = || live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).target_of_path(ws, root, path, Some(self.texts.now));
            let target = if path.is_empty() { None } else { asked() };
            self.of.known.lock().unwrap_or_else(|e| e.into_inner()).insert(of, target.clone());
            target
        })
    }

    fn item_of(&self, lead: &Lead) -> Option<Item<'a>> {
        let place = match lead {
            Lead::Indexed(root, path) => return self.texts.known_target(self.target(root, path)?),
            Lead::Elsewhere => return None,
            Lead::Item(_, file, at, _) => self.place(file, *at)?,
            Lead::Module(krate, module) => {
                let module = &self.of.crates[*krate].modules[*module];
                match module.at {
                    Some(at) => self.place(&module.file, at)?,
                    None if self.of.text(&module.file).is_none() => return None,
                    None => LiveLocation { file: PathBuf::from(&module.file), line: 1, col: 1, end_line: 1, end_col: 1, live: true },
                }
            }
        };
        self.texts.known_target(NameTarget { indexed: None, place: Some(place) })
    }

    /// The place of the name at the byte `at` of `file`.
    fn place(&self, file: &str, at: usize) -> Option<LiveLocation> {
        let text = self.of.text(file)?;
        let name = raw_names::token_at(text, at)?;
        let start = text[..name.start].rfind('\n').map_or(0, |end| end + 1);
        let (line, col) = (text[..start].matches('\n').count() as u32 + 1, text[start..name.start].chars().count() as u32 + 1);
        Some(LiveLocation { file: PathBuf::from(file), line, col, end_line: line, end_col: col + text[name].chars().count() as u32, live: true })
    }
}

/// Where the variable or the type parameter is declared whose name is at the byte `at`.
fn variable_at(parsed: &Parsed<'_>, at: usize) -> Option<usize> {
    let text = parsed.text;
    let document = parsed.document.get_or_init(|| DocumentOverlay::new_with_provenance(String::new(), &text.file, 0, text.text.clone(), true));
    let (line, col) = document.byte_to_char_line_col(at);
    let (line, col) = places_in_tree(document, &parsed.tree, line, col).declared?;
    Some(document.line_char_col_to_byte(line, col))
}
