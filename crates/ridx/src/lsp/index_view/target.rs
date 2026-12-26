/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a question about a name is about: an item of the index, or what new text declares. Of that the text tells the kind, the struct that a
//! field is in, and the trait that an `impl` has an item of.

use super::places::Place;
use super::typed::{file_of, name_of, Texts};
use super::{byte_at, byte_of_place};
use crate::live::LiveLocation;
use crate::lsp::editing::shorthand::Shorthands;
use crate::lsp::navigation::declared::{field_of, is_module_of_file, item_of_trait, kind_at, part_at, trait_of, OfTrait};
use crate::lsp::navigation::live_db_for;
use ridx_format::workspace::navigation::Items;
use ridx_format::{raw_names, DefKind, ResolvedDefinition};
use std::borrow::Cow;
use std::collections::HashSet;

/// What a name stands for: a definition of the index, or the place where new text declares it.
pub(super) type Item<'a> = Result<ResolvedDefinition<'a>, LiveLocation>;

/// What a question is about.
pub(super) enum Target<'a> {
    /// An item of the index, with the places of the indexed texts that declare or use it, and what else is meant when it is: a macro can make
    /// an item where no text has it.
    Indexed(ResolvedDefinition<'a>, HashSet<(String, Place)>, Option<Items<'a>>),
    New(New<'a>),
}

/// Something that new text declares.
pub(super) struct New<'a> {
    pub place: LiveLocation,
    /// `Local` for a variable, also where it is not known.
    pub kind: DefKind,
    /// The struct or the variant that a field is in.
    pub of: Option<Item<'a>>,
    /// Whether it is an item of a trait, as the trait or an implementation has it.
    pub is_of_trait: bool,
    /// Why it cannot be renamed, if it cannot.
    pub refusal: Option<&'static str>,
}

impl<'a> Texts<'a> {
    /// What the name at byte `at` of `text`, the file `file`, declares, or stands for. Where it declares something it stands for that, whatever
    /// else has the name.
    pub fn named_at(&self, file: &str, text: &str, at: usize) -> Option<Item<'a>> {
        let named = || self.declaration(file, at).or_else(|| self.target_at(file, text, at));
        let by_text = || named().or_else(|| self.if_compiled((file, text, at), named)).or_else(|| self.named_through(file, text, at));
        self.declared_in_library(file, text, at).map(Ok).or_else(by_text)
    }

    /// The item of a trait that the one at `place`, which new text declares in an `impl`, is the implementation of.
    pub fn of_trait(&self, place: &LiveLocation) -> Option<Item<'a>> {
        let file = name_of(&place.file);
        let at = byte_of_place(&self.text_now(&file)?, place) as u32;
        let target = live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).trait_item_at(self.ws, &file, at, Some(self.now));
        target.and_then(|target| self.known_target(target)).or_else(|| self.of_trait_by_name(&file, at as usize))
    }

    /// The same by the text, for one in the body of a function.
    fn of_trait_by_name(&self, file: &str, at: usize) -> Option<Item<'a>> {
        let text = self.text_now(file)?;
        let tree = ridx_syntax::parse(&text);
        let (Some(OfTrait::Implements(of)), kind) = (trait_of(&tree, at), kind_at(&tree, at)?) else { return None };
        let name = raw_names::of_token(&text[raw_names::token_at(&text, at)?]);
        let of = self.target_at(file, &text, of)?;
        let known = of.as_ref().ok().and_then(|of| self.ws.find_definition_by_path(&format!("{}::{name}", self.ws.full_path(of))));
        if let Some(item) = known.filter(|item| item.kind == kind) {
            return Some(Ok(item));
        }
        // The text of now alone has the item.
        let of = match of {
            Ok(of) => self.place_now(&of)?,
            Err(place) => place,
        };
        let file = name_of(&of.file);
        let text = self.text_now(&file)?;
        self.declaration(&file, item_of_trait(&ridx_syntax::parse(&text), byte_of_place(&text, &of), (kind, name))?)
    }

    /// The same for a rename: of an implementation it is about the item of the trait.
    pub fn renamed_at(&self, file: &str, text: &str, at: usize) -> Option<Item<'a>> {
        let renamed = || Some(self.or_of_trait(self.declaration(file, at).or_else(|| self.target_at(file, text, at))?));
        renamed().or_else(|| self.if_compiled((file, text, at), renamed)).or_else(|| Some(self.or_of_trait(self.named_through(file, text, at)?)))
    }

    /// The item of the trait that `item` is the implementation of, or `item`.
    fn or_of_trait(&self, item: Item<'a>) -> Item<'a> {
        let of_trait = match &item {
            Err(place) => self.of_trait(place),
            // The trait can have the item since the implementation was indexed.
            Ok(def) if matches!(def.kind, DefKind::AssocFn | DefKind::AssocConst | DefKind::AssocTy) => {
                self.place_now(def).and_then(|place| self.of_trait(&place)).filter(Result::is_err)
            }
            Ok(_) => None,
        };
        of_trait.unwrap_or(item)
    }

    /// The field that only new text has whose name before a `:` is at the byte `at` of `text`, the file `file`, in the call of a macro.
    pub fn field_in_macro(&self, file: &str, text: &str, at: usize) -> Option<Item<'a>> {
        let of = self.targets(file, None, (&[Shorthands::of(text).struct_in_macro(at)?], true)).pop()??;
        let name = raw_names::of_token(&text[raw_names::token_at(text, at)?]);
        // Where the struct is declared now.
        let file = of.as_ref().map_or_else(|place| name_of(&place.file), file_of);
        let text = self.text_of(&file)?;
        let of = match &of {
            Ok(def) => byte_at(text, self.declared_now(def)?.0),
            Err(place) => byte_of_place(text, place),
        };
        self.declaration(&file, field_of(&ridx_syntax::parse(text), of, name)?.start)
    }

    pub fn target_of(&self, item: Item<'a>) -> Target<'a> {
        match item {
            Ok(def) => Target::Indexed(def, HashSet::new(), None),
            Err(place) => Target::New(self.new_at(place)),
        }
    }

    /// What new text declares at `place`.
    pub fn new_at(&self, place: LiveLocation) -> New<'a> {
        let file = name_of(&place.file);
        let text = self.text_now(&file).unwrap_or_default();
        let (tree, at) = (ridx_syntax::parse(&text), byte_of_place(&text, &place));
        if let Some((kind, of)) = part_at(&tree, at) {
            let of = if kind == DefKind::Field { self.declaration(&file, of) } else { None };
            return New { place, kind, of, is_of_trait: false, refusal: None };
        }
        let (kind, of_trait) = (kind_at(&tree, at).unwrap_or(DefKind::Local), trait_of(&tree, at));
        let refusal = match of_trait {
            Some(OfTrait::Implements(_)) => Some("the trait that it implements an item of is not known"),
            _ if is_module_of_file(&tree, at) => Some("the file of the module is not indexed yet"),
            _ => None,
        };
        New { place, kind, of: None, is_of_trait: of_trait.is_some(), refusal }
    }

    /// The text that `file` has now.
    pub fn text_now(&self, file: &str) -> Option<Cow<'a, str>> {
        self.text_of(file).map(Cow::Borrowed).or_else(|| std::fs::read_to_string(file).ok().map(Cow::Owned))
    }

    /// The same, when it is open or was edited.
    fn text_of(&self, file: &str) -> Option<&'a str> {
        self.now.get(file).map(|open| open.text.as_str()).or_else(|| self.files.get(file).map(|moved| moved.now.as_str()))
    }
}
