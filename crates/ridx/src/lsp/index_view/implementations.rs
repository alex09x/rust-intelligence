/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The implementations that are in new text: the `impl`s of a trait or a type, and what they have for an item of the trait. The index knows those in the
//! indexed texts.

use super::givers::{names_in_index, other_names};
use super::places::{place, place_at, places_at, range, Place};
use super::possible::Gaps;
use super::target::{Item, Target};
use super::typed::{name_of, Same, Texts, Uses};
use super::uses::{text_of, uri_of};
use super::visibilities::line_and_col;
use super::with_text_crates::{add_implementing, There};
use super::without_index::{item_at, own_name};
use super::{byte_at, byte_of_place, of_index, Asked, Handler, IndexView, Items, World};
use crate::lsp::error::LspResult;
use crate::lsp::navigation::declared::{header_of, item_in, trait_in_header, trait_of, OfTrait};
use crate::lsp::navigation::impl_line::self_type_of;
use crate::lsp::navigation::implementations_of;
use crate::lsp::position_converter::Moved;
use crate::lsp::protocol::uri_to_path;
use ridx_format::{raw_names, DefKind};
use ridx_syntax::{NodeId, SyntaxKind as K, TokenKind as T};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

const DERIVED: [&str; 9] = ["Clone", "Copy", "Debug", "Default", "Eq", "Hash", "Ord", "PartialEq", "PartialOrd"];

/// What the `impl`s are looked for of.
struct Implemented<'a> {
    /// The trait or the type that they name.
    of: Item<'a>,
    name: String,
    is_trait: bool,
    /// The kind and the name of the item of the trait that they have.
    member: Option<(DefKind, String)>,
}

/// An `impl`: the name of the trait or the type in its header, and what is shown of it.
struct Found {
    name: Range<usize>,
    shown: Range<usize>,
    /// Where the index can have it: in the header, or at the name of the item.
    around: Range<usize>,
}

impl IndexView {
    /// The answer of `handler` to what implements the item that `msg` asks about, with the implementations in new text.
    pub(super) fn implementations(&mut self, msg: &Value, mut world: World<'_>, handler: &Handler<'_>) -> LspResult<Value> {
        if let Some(There::Indexed(question)) = self.asked_by_text(msg, &mut world).filter(|there| !there.is_asked(msg)) {
            return self.implementations(&question, world, handler);
        }
        let Items { value, mut files, .. } = self.items_and_files(msg, World { mr: world.mr, ov: &mut *world.ov, conv: &mut *world.conv }, handler);
        let (asked, mut known) = (Asked::of(msg), value?);
        let ws = world.mr.find_workspace_for_path(Path::new(&asked.file));
        let text = text_of(&asked, &mut world);
        let crates = ws.and_then(|ws| self.text_crates(ws, &world));
        if let Some((ws, of)) = ws.zip(crates.as_ref()) {
            add_implementing(of, &asked, &text, ws, &mut files, &world);
        }
        let Some((ws, at)) = ws.filter(|_| !files.is_empty() || crates.is_some()).zip(asked.at) else { return Ok(known) };
        let named = |texts: &Texts<'_>| {
            let name = raw_names::token_at(&text, byte_at(&text, at))?;
            let item = item_at(&asked, (at, &text, name.start), texts, false)?;
            ws.number_of(&texts.of_trait(item.as_ref().err()?)?.ok()?)
        };
        // Of a new implementation the index has the others, by the item of the trait.
        let of_trait = named(&Texts { ws, now: world.ov, files: &files }).and_then(|(unit, number)| ws.definition_by_number(unit, number));
        if let Some(def) = of_trait {
            let of_def: &Handler<'_> = &|_, _, ov, conv| Ok(implementations_of(ws, &def, ov, conv));
            let of_index = self.items_now(msg, msg, files, &mut world, of_def);
            (known, files) = (of_index.value?, of_index.files);
        }
        let texts = Texts { ws, now: world.ov, files: &files };
        let item = raw_names::token_at(&text, byte_at(&text, at)).and_then(|name| item_at(&asked, (at, &text, name.start), &texts, false));
        let Some(Implemented { of, name, is_trait, member }) = item.and_then(|item| texts.implemented(item)) else { return Ok(known) };
        let (target, mut conv) = (texts.target_of(of), of_index(&files));
        let mut names = other_names(texts, &target, |_| true, &mut conv);
        if let (Some(_), Target::Indexed(def, ..)) = (&crates, &target) {
            names.extend(names_in_index(ws, def, &mut conv));
        }
        self.possible.begin(&name);
        names.insert(name);
        let gaps = crates.as_ref().map(|of| Gaps::new(&texts, of, &target));

        let mut all = known.as_array().cloned().unwrap_or_default();
        let is_derived = is_trait && member.is_none() && matches!(&target, Target::Indexed(def, ..) if ws.is_external_path(&def.resolved_path()));
        let own = if is_trait { None } else { texts.place_of_type(&target) };
        let is_in = |one: &Value, file: &str| uri_to_path(one["uri"].as_str().unwrap_or_default()) == file;
        for (file, moved) in &files {
            // `#[derive(Debug)]` is an implementation of the trait, and one that the type has.
            let of_type = own.as_ref().filter(|(of, _)| of == file).map(|(_, at)| *at);
            let known: HashSet<Place> = all.iter().filter(|one| is_in(one, file)).filter_map(|one| place(&one["range"]["start"])).collect();
            let is_new = |start: Place| moved.is_new(start.0) && !known.contains(&start);
            for name in derived(&moved.now, of_type).into_iter().filter(|name| is_new(place_at(&moved.now, name.start))) {
                if of_type.is_some() || is_derived && names.contains(&moved.now[name.clone()]) {
                    all.push(json!({ "uri": uri_of(file, world.ov), "range": range(place_at(&moved.now, name.start), place_at(&moved.now, name.end)) }));
                }
            }
            let (text, found) = (&moved.now, new_impls(moved, is_trait, member.as_ref()));
            // An item on a line that stayed can be in an `impl` of something else now.
            let places: Vec<Range<Place>> = found.iter().map(|one| place_at(text, one.around.start)..place_at(text, one.around.end)).collect();
            let is_looked_at = |start: Place| places.iter().any(|around| around.contains(&start));
            all.retain(|one| !is_in(one, file) || !place(&one["range"]["start"]).is_some_and(is_looked_at));
            for name in &names {
                let uses = Uses { texts, name, target: &target };
                let named: Vec<&Found> = found.iter().filter(|one| raw_names::is_token_of(&text[one.name.clone()], name)).collect();
                let made = if is_trait && moved.by_text.is_some() { texts.in_made_impls(file, moved, name) } else { Vec::new() };
                if named.is_empty() && made.is_empty() || !uses.can_be_in(file) {
                    continue;
                }
                let (named_at, made_at) = (places_at(text, named.iter().map(|one| one.name.start)), places_at(text, made.iter().copied()));
                let lines: HashSet<u32> = named_at.iter().chain(&made_at).map(|&(line, _)| line).collect();
                let mut told = uses.told(file, moved, |line, _| lines.contains(&line), &mut conv);
                told.retain(|((start, _), _)| named_at.contains(start) || made_at.contains(start));
                // For which type a macro has it, or whether at all, is not known.
                told.iter_mut().filter(|((start, _), same)| *same == Same::Yes && made_at.contains(start)).for_each(|(_, same)| *same = Same::Unknown);
                if let Some(gaps) = &gaps {
                    self.possible.add(&texts, gaps, (file, moved, name), &told);
                }
                let is_it = |one: &&Found| told.contains(&((place_at(text, one.name.start), place_at(text, one.name.end)), Same::Yes));
                for Found { shown, .. } in named.into_iter().filter(is_it) {
                    all.push(json!({ "uri": uri_of(file, world.ov), "range": range(place_at(text, shown.start), place_at(text, shown.end)) }));
                }
            }
        }
        if let Some(gaps) = &gaps {
            let told = &mut |file: &str, moved: &Moved, name: &str| {
                let found = new_impls(moved, is_trait, member.as_ref());
                let is_header = |line: u32, col: u32| found.iter().any(|one| line_and_col(&moved.now, one.name.start) == (line, col));
                Uses { texts, name, target: &target }.told(file, moved, is_header, &mut conv)
            };
            self.possible.add_unnamed(&texts, gaps, &world, &names, told);
        }
        all.sort_by_key(|one| (one["uri"].as_str().unwrap_or_default().to_string(), place(&one["range"]["start"])));
        Ok(all.into())
    }
}

impl<'a> Texts<'a> {
    /// The bytes where `moved`, the file `file`, has the name `name` in code that can be the header of an `impl` once a macro is called: in what the macros get that
    /// are not of the standard library, and in front of a `for` that a `macro_rules!` has.
    fn in_made_impls(&self, file: &str, moved: &Moved, name: &str) -> Vec<usize> {
        let parsed = moved.parsed(file);
        let (tree, text) = (parsed.tree(), &moved.now);
        let calls = self.in_unknown_calls(file, tree);
        let is_in_rules = |at: usize| tree.ancestors(tree.covering(at)).any(|node| tree.kind(node) == K::MacroRules);
        let is_in_header = |at: usize| {
            let behind = tree.tokens.partition_point(|token| token.start as usize <= at);
            tree.tokens[behind..].iter().map(|token| token.kind).take_while(|kind| !matches!(kind, T::LBrace | T::RBrace | T::Semi)).any(|kind| kind == T::For)
        };
        let can_be = |at: usize| calls.iter().any(|call| call.contains(&at)) || is_in_rules(at) && is_in_header(at);
        raw_names::places(text, name).map(|place| place.start).filter(|&at| moved.is_read_anew(place_at(text, at).0) && can_be(at)).collect()
    }

    /// What an `impl` names that implements `item`. `None` for what nothing implements.
    fn implemented(&self, item: Item<'a>) -> Option<Implemented<'a>> {
        use DefKind::{AssocConst, AssocFn, AssocTy, Enum, Struct, Trait, TyAlias, Union};
        let kind = item.as_ref().map_or_else(|place| self.new_at(place.clone()).kind, |def| def.kind);
        if matches!(kind, Struct | Enum | Union | TyAlias | Trait) {
            return Some(Implemented { name: self.name_of(&item)?, of: item, is_trait: kind == Trait, member: None });
        }
        if !matches!(kind, AssocFn | AssocConst | AssocTy) {
            return None;
        }
        let current = |place: &crate::live::LiveLocation, declaration_only: bool| {
            let file = name_of(&place.file);
            let text = self.text_now(&file)?;
            match trait_of(&ridx_syntax::parse(&text), byte_of_place(&text, place))? {
                OfTrait::Declared(at) => self.declaration(&file, at),
                OfTrait::Implements(_) if declaration_only => None,
                OfTrait::Implements(at) => self.target_at(&file, &text, at),
            }
        };
        let of = match &item {
            Ok(def) => {
                // Follow the declaration, not an impl that could now implement a different trait.
                let declared = self.ws.find_trait_item_declaration(def);
                let member = declared.as_ref().unwrap_or(def);
                self.on_kept_line(member).and_then(|place| current(&place, true)).or_else(|| {
                    let path = self.ws.full_path(member);
                    Some(Ok(self.ws.trait_over_derive(self.ws.find_definition_by_path(path.rsplit_once("::")?.0)?)))
                })?
            }
            Err(place) => current(place, false)?,
        };
        let is_trait = of.as_ref().map_or_else(|place| self.new_at(place.clone()).kind, |def| def.kind) == Trait;
        if !is_trait {
            return None;
        }
        Some(Implemented { name: self.name_of(&of)?, of, is_trait, member: Some((kind, self.name_of(&item)?)) })
    }

    /// What an `impl` names that implements `item`, and the name of that.
    pub fn implemented_name(&self, item: Item<'a>) -> Option<(Item<'a>, String)> {
        self.implemented(item).map(|implemented| (implemented.of, implemented.name))
    }

    /// The file of a type, and the byte that its name starts at there now.
    fn place_of_type(&self, of: &Target<'_>) -> Option<(String, usize)> {
        let place = match of {
            Target::Indexed(def, ..) => self.place_now(def)?,
            Target::New(new) => new.place.clone(),
        };
        let file = name_of(&place.file);
        let at = byte_of_place(&self.text_now(&file)?, &place);
        Some((file, at))
    }

    /// The name that `item` is declared with.
    pub fn name_of(&self, item: &Item<'_>) -> Option<String> {
        match item {
            Ok(def) => Some(own_name(def).to_string()),
            // A module with a file of its own is at the start of that, where no name is.
            Err(place) if place.is_file() => {
                let own = if place.file.ends_with("mod.rs") { place.file.parent()? } else { &place.file };
                Some(own.file_stem()?.to_str()?.to_string())
            }
            Err(place) => {
                let text = self.text_now(&name_of(&place.file))?;
                raw_names::token_at(&text, byte_of_place(&text, place)).map(|name| raw_names::of_token(&text[name]).to_string())
            }
        }
    }
}

/// The traits that the compiler derives, by the names that `text` has them under in a `#[derive(…)]`: for the type whose name starts at the byte `of`, or
/// for each.
fn derived(text: &str, of: Option<usize>) -> Vec<Range<usize>> {
    if !text.contains("derive") {
        return Vec::new();
    }
    let tree = ridx_syntax::parse(text);
    let is_it = |node: NodeId| of.is_none_or(|of| tree.child(node, K::Name).is_some_and(|name| tree.range(name).start == of));
    let types = tree.descendants(tree.root()).filter(|&node| matches!(tree.kind(node), K::Struct | K::Enum | K::Union) && is_it(node));
    let attributes = types.flat_map(|node| tree.children(node).filter(|&part| tree.kind(part) == K::Attr).collect::<Vec<_>>());
    let names = attributes.flat_map(|attribute| {
        let tokens: Vec<_> = tree.tokens_of(attribute).iter().filter(|token| !token.is_trivia()).collect();
        let is_derive = tokens.get(2).is_some_and(|token| token.text(text) == "derive");
        tokens.into_iter().filter(|_| is_derive).map(|token| token.start as usize..token.end as usize).collect::<Vec<_>>()
    });
    names.filter(|name| DERIVED.contains(&&text[name.clone()])).collect()
}

/// The `impl`s of `moved` that the index does not have as they are, by the trait that they name or by their type. `member`: the item that they have.
fn new_impls(moved: &Moved, is_trait: bool, member: Option<&(DefKind, String)>) -> Vec<Found> {
    let tree = ridx_syntax::parse(&moved.now);
    let line = |byte: usize| place_at(&moved.now, byte).0;
    let is_new = |bytes: &Range<usize>| (line(bytes.start)..=line(bytes.end)).any(|line| moved.is_read_anew(line));
    let impls = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::Impl);
    let found = impls.filter_map(|node| {
        // Not `impl Tr for &One`.
        let is_plain = || tree.children(node).filter(|&part| tree.kind(part).is_type()).last().is_some_and(|ty| tree.kind(ty) == K::PathType);
        let name = if is_trait { trait_in_header(&tree, node) } else { header_of(&tree, node).filter(|_| is_plain()).map(|(ty, _)| ty) }?;
        let shown = match member {
            Some((kind, name)) => item_in(&tree, node, (*kind, name)),
            None => self_type_of(&tree, node),
        }?;
        let whole = tree.range(node);
        let header = whole.start..tree.child(node, K::ItemList).map_or(whole.end, |items| tree.range(items).start);
        let is_changed = is_new(&header) || is_new(&shown);
        let around = if member.is_some() { shown.clone() } else { header };
        is_changed.then_some(Found { name, shown, around })
    });
    found.collect()
}
