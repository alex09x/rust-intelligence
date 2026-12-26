/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What another configuration has in place of the item that a rename is about: `sys::Handle` is that of a module for each platform. Code that
//! both have names it, so it is renamed too.

use super::alternatives::In;
use super::conditions::{conditions_around, Condition, Flag};
use super::givers::place_in;
use super::left_out::Configuration;
use super::names_left_out::NamesLeftOut;
use super::places::Place;
use super::setting::Setting;
use super::target::Target;
use super::typed::{file_of, is_item, is_member, name_of, Same, Uses};
use super::{byte_at, byte_of_place};
use crate::lsp::position_converter::PositionConverter;
use crate::overlay::macro_args::MacroArgs;
use ridx_format::raw_names;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// In how many files it is looked up what the code there stands for, and at how many members and names in macro calls of each. The other names of a
/// file are looked up at once.
const FILES: usize = 32;
const ALONE: usize = 8;

impl Uses<'_> {
    /// What the names at `places`, uses of the target, stand for in the configuration `there`, where that is something else. It has the flags of
    /// `setting` in place of those that `is_set` tells.
    pub fn others_there(
        &self,
        (there, setting): (&Configuration<'_>, &Setting),
        (left_out, is_set): (&NamesLeftOut, &dyn Fn(&Flag) -> bool),
        places: &HashSet<In>,
        conv: &mut PositionConverter,
    ) -> BTreeSet<In> {
        let own = match self.target {
            Target::Indexed(def, ..) => file_of(def),
            Target::New(new) => name_of(&new.place.file),
        };
        let mut by_file: BTreeMap<(bool, &str), BTreeSet<Place>> = BTreeMap::new();
        places.iter().for_each(|(file, at)| _ = by_file.entry((*file == own, file)).or_default().insert(*at));
        let holds = |conditions: BTreeSet<Condition>| conditions.iter().all(|one| setting.holds(one, is_set));
        let (mut found, texts) = (BTreeSet::new(), &self.texts);
        for ((_, file), places) in by_file.into_iter().filter(|((_, file), _)| holds(left_out.around(file))).take(FILES) {
            let Some(text) = texts.text_now(file) else { continue };
            let (tree, now, macros) = (ridx_syntax::parse(&text), there.text_of(file).unwrap_or(&text), MacroArgs::of(&text));
            let bytes = places.into_iter().map(|at| byte_at(&text, at)).filter(|&at| holds(conditions_around(&tree, at, left_out.macros())));
            let is_plain = |&at: &usize| !is_member(&text, at) && raw_names::token_at(&text, at).is_some_and(|name| macros.at(&name).is_none());
            let (plain, alone): (Vec<usize>, Vec<usize>) = bytes.partition(is_plain);
            let mut others = texts.targets(file, None, (&plain, false));
            others.extend(alone.into_iter().take(ALONE).map(|at| texts.target_at(file, now, at)));
            for other in others.into_iter().flatten() {
                let (kind, place) = match &other {
                    Ok(def) => (def.kind, texts.now_of(def, left_out.place_to_ask(texts, def, conv))),
                    Err(place) => {
                        let file = name_of(&place.file);
                        let at = texts.text_now(&file).map(|text| place_in(&text, byte_of_place(&text, place)));
                        (texts.new_at(place.clone()).kind, at.map(|at| (file, at)))
                    }
                };
                let Some((file, at)) = place else { continue };
                // A `use … as` can give it the name. That is renamed then, and not the item.
                let is_named = |text: &str| raw_names::token_at(text, byte_at(text, at)).is_some_and(|name| raw_names::is_token_of(&text[name], self.name));
                // `File { raw }` names a field and a variable.
                if is_item(kind) && texts.text_now(&file).is_some_and(|text| is_named(&text)) && self.is_target(other, conv) == Same::No {
                    found.insert((file, at));
                }
            }
        }
        found
    }
}
