/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a name stands for in text that is new since the index was made, and where such text uses it.

use super::givers::{place_in, text_of};
use super::look::Look;
use super::places::{byte_of, byte_of_col, character_of, Place};
use super::target::{New, Target};
use super::through_crates::Through;
use super::Files;
use crate::live::{LiveLocation, NameTarget};
use crate::lsp::editing::alias_names::Parsed;
use crate::lsp::is_new_file;
use crate::lsp::navigation::{live_db_for, type_definition_parse};
use crate::lsp::position_converter::{Moved, PositionConverter};
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use crate::lsp::reindex::is_cached_source;
use crate::overlay::macro_args::MacroArgs;
use crate::overlay::mapping::strip_trailing_whitespace_and_comments;
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
use std::cell::OnceCell;
use std::path::Path;

/// What a name in new text is to the one asked about.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Same {
    Yes,
    /// Where it is declared.
    Declared,
    No,
    Unknown,
}

/// Places of a name, each with what it is there.
pub(super) type Told = Vec<((Place, Place), Same)>;

/// The name of a file as the documents of messages have it.
pub(super) fn name_of(path: &Path) -> String {
    uri_to_path(&path_to_uri(&path.to_string_lossy()))
}

pub(super) fn file_of(def: &ResolvedDefinition<'_>) -> String {
    name_of(&type_definition_parse::on_disk(def.resolved_path()))
}

/// The definition of the index that `def` is, by its file and the place of its name there.
pub(super) fn place_of(def: &ResolvedDefinition<'_>, conv: &mut PositionConverter) -> (String, Place) {
    let file = file_of(def);
    let character = conv.char_col_to_utf16_col(&file, def.start_line, def.start_col);
    (file, (def.start_line.saturating_sub(1), character))
}

/// The texts that a name is looked up in.
#[derive(Clone, Copy)]
pub(super) struct Texts<'a> {
    pub ws: &'a WorkspaceIndex,
    pub now: &'a OverlayManager,
    pub files: &'a Files,
}

impl<'a> Texts<'a> {
    /// What the name at byte `at` of `text`, the file `file`, stands for: a definition of the index, or the place where new text declares
    /// it.
    pub fn target_at(&self, file: &str, text: &str, at: usize) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        let name = raw_names::token_at(text, at)?;
        let macros = MacroArgs::of(text);
        match macros.at(&name) {
            Some(argument) if argument.literal.is_some() && !argument.is_use => return None,
            Some(argument) if !argument.can_be_use(text) => {
                // `vec![Config { size: 1 }]`
                let field = self.targets(file, None, (&[name.start], false)).pop()?;
                return field.filter(|found| found.as_ref().is_ok_and(|field| field.kind == DefKind::Field)).or_else(|| self.field_in_macro(file, text, name.start));
            }
            Some(argument) if argument.literal.is_some() => return self.targets(file, Some(&macros.without_strings(text)), (&[name.start], false)).pop()?,
            _ => {}
        }
        if is_member(text, name.start) {
            return self.member(file, name.start);
        }
        self.targets(file, None, (&[name.start], false)).pop()?
    }

    /// What the names at the bytes `names` of `file` stand for, none of them behind a dot. For those in strings `text` is the one
    /// [without them](MacroArgs::without_strings). `of_fields`: see
    /// [`LiveDb::name_targets_in`](crate::live::LiveDb::name_targets_in).
    pub fn targets(&self, file: &str, text: Option<&str>, (names, of_fields): (&[usize], bool)) -> Vec<Option<Result<ResolvedDefinition<'a>, LiveLocation>>> {
        if names.is_empty() {
            return Vec::new();
        }
        let bytes: Vec<u32> = names.iter().map(|&at| at as u32).collect();
        let found = live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).name_targets_in(self.ws, file, text, (&bytes, of_fields), Some(self.now));
        found.map_or_else(|| vec![None; names.len()], |found| found.into_iter().map(|target| self.known_target(target?)).collect())
    }

    /// What the field or method at the byte `name` of `file` is.
    fn member(&self, file: &str, name: usize) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        let target = live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).member_target(self.ws, file, name, Some(self.now));
        self.known_target(target?)
    }

    /// What the name at byte `at` of `text`, the file `file`, declares: a definition of the index, or the place itself.
    pub fn declared(&self, file: &str, text: &str, at: usize) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        let target = live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).declared_target(self.ws, file, at as u32, Some(self.now));
        let by_line = || {
            let moved = self.files.get(file)?;
            let start = place_in(text, raw_names::token_at(text, at)?.start);
            let (def, before) = self.before(file, moved, start)?;
            (file_of(&def) == file && (def.start_line, def.start_col) == before).then_some(Ok(def))
        };
        let name = raw_names::of_token(&text[raw_names::token_at(text, at)?]);
        let has_name = |found: &Result<ResolvedDefinition<'_>, _>| found.as_ref().map_or(true, |def| def.name.rsplit("::").next() == Some(name));
        target.and_then(|target| self.known_target(target)).filter(has_name).or_else(by_line)
    }

    /// The same for each name that declares something, also a field, a variant or a parameter in new text.
    pub fn declaration(&self, file: &str, at: usize) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        let target = live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).declaration_at(self.ws, file, at as u32, Some(self.now));
        self.known_target(target?)
    }

    /// What the index has where the name at `start` of the text of now was, and the line and column of that, from 1.
    fn before(&self, file: &str, moved: &Moved, start: Place) -> Option<(ResolvedDefinition<'a>, (u32, u32))> {
        // Of a file that it does not have the index would tell another item of the name.
        let (start, _) = if moved.is_unindexed { None } else { moved.name_before(start) }?;
        let line = moved.indexed.lines().nth(start.0 as usize)?;
        let place = (start.0 + 1, line[..byte_of(line, start.1)].chars().count() as u32 + 1);
        Some((self.ws.find_definition_at(file, place.0, place.1)?, place))
    }

    pub fn known_target(&self, target: NameTarget) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        let def = target.indexed.and_then(|(reader, number)| self.ws.definition_by_number(reader, number));
        def.map(Ok).or_else(|| self.known(target.place?))
    }

    /// Whether no other file can name the items of `file`, which the index does not have.
    pub fn is_root_of_target(&self, file: &str) -> bool {
        live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).is_root_of_target(self.ws, file, Some(self.now))
    }

    /// Whether `place` is on a line that the indexed text of its file does not have.
    pub fn is_new(&self, place: &LiveLocation) -> bool {
        place.file.to_str().and_then(|file| self.files.get(file)).is_some_and(|moved| moved.is_new(place.line - 1))
    }

    /// The definition that the index has at `place`, also when that is in the text of now and was there before.
    fn known(&self, place: LiveLocation) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        let file = name_of(&place.file);
        if !place.live {
            return self.ws.find_definition_at(&file, place.line, place.col).map(Ok);
        }
        let before = match self.files.get(&file) {
            Some(moved) if !moved.is_unindexed => (|| {
                let line = moved.now.lines().nth(place.line as usize - 1)?;
                let (def, before) = self.before(&file, moved, (place.line - 1, character_of(line, byte_of_col(line, place.col))))?;
                // `Point { x }` in a pattern names a field where it declares a variable.
                (def.kind != DefKind::Field || (def.start_line, def.start_col) == before).then_some(def)
            })(),
            // Of a new file the index has nothing, and of the standard library the items without the texts.
            Some(_) if !is_cached_source(Path::new(&file)) => None,
            // In another configuration a part of what is declared there can differ, on the same lines.
            _ => self.ws.find_definition_at(&file, place.line, place.col).filter(|def| (def.start_line, def.start_col) == (place.line, place.col) && file_of(def) == file),
        };
        let place = LiveLocation { file: file.into(), ..place };
        Some(before.ok_or(place))
    }
}

/// Whether the name at byte `at` is that of a field or a method behind a dot, and not behind a comment that ends with one.
pub(super) fn is_member(text: &str, at: usize) -> bool {
    strip_trailing_whitespace_and_comments(&text[..at]).strip_suffix('.').is_some_and(|before| !before.ends_with('.'))
}

/// Whether what is of `kind` can be named outside of the item that declares it.
pub(super) fn is_item(kind: DefKind) -> bool {
    !matches!(kind, DefKind::Local | DefKind::TyParam | DefKind::ConstParam | DefKind::LifetimeParam)
}

/// Whether a name of `kind` is looked up in modules, where a new item or import can hide it.
pub(super) fn can_be_hidden(kind: DefKind) -> bool {
    is_item(kind) && !matches!(kind, DefKind::Field | DefKind::AssocFn | DefKind::AssocConst | DefKind::AssocTy)
}

/// Looks for the uses of one name in new text.
pub(super) struct Uses<'a> {
    pub texts: Texts<'a>,
    pub name: &'a str,
    pub target: &'a Target<'a>,
}

impl Uses<'_> {
    /// Whether the code of `file` can name the target: it is in the crate of that, or in one that uses the crate.
    pub fn can_be_in(&self, file: &str) -> bool {
        let ws = self.texts.ws;
        let (of, crates) = match self.target {
            Target::Indexed(def, ..) => (file_of(def), is_item(def.kind).then(|| def.reader_idx.into_iter().collect())),
            Target::New(new) => {
                let of = new.place.file.to_string_lossy().into_owned();
                let crates: Vec<usize> = ws.reader_indices_for_file(&of);
                (of, is_item(new.kind).then_some(crates))
            }
        };
        let (Some(crates), false) = (crates, of == file) else { return of == file };
        let here: Vec<usize> = ws.reader_indices_for_file(file);
        let name = |reader: &usize| ws.readers()[*reader].crate_name();
        let is_seen =
            |of: &usize| matches!(name(of), "core" | "alloc" | "std" | "proc_macro") || here.iter().any(|reader| name(reader) == name(of)) || ws.is_reader_in_dep_graph(&here, *of);
        here.is_empty() || crates.is_empty() || crates.iter().any(is_seen)
    }

    /// The places of `moved`, the file `file`, on lines that are new or changed and have the name: with what it is there. Of a file that the index
    /// does not have those are all lines.
    pub fn in_new_text(&self, file: &str, moved: &Moved, conv: &mut PositionConverter) -> Told {
        let mut told = self.told(file, moved, |line, _| moved.is_new(line), conv);
        self.tell_left_out((file, moved), &mut told, conv);
        // Code that no crate compiles can name what is not known here, and stays then.
        let is_unknown = |told: &Told| told.iter().any(|(_, same)| *same == Same::Unknown);
        if moved.is_unindexed && matches!(self.target, Target::Indexed(..)) && is_unknown(&told) && !is_new_file(self.texts.ws, file, self.texts.now) {
            told.retain(|(_, same)| *same != Same::Unknown);
        }
        told
    }

    /// The places of `moved`, the file `file`, that have the name and `is_asked` holds for, given the line from 0 and the column in
    /// characters from 1: with what the name is there.
    pub fn told(&self, file: &str, moved: &Moved, is_asked: impl Fn(u32, u32) -> bool, conv: &mut PositionConverter) -> Told {
        let Some((found, tree, macros)) = self.names(moved, is_asked) else { return Vec::new() };
        let in_macro = |at: usize| macros.at(&raw_names::token_at(&moved.now, at)?);
        let field_of = |at: usize| moved.shorthands().struct_in_macro(at).filter(|_| self.is_kind(&[DefKind::Field]));
        let look = |at: usize| match in_macro(at) {
            _ if field_of(at).is_some() => Look::PartOf(field_of(at)),
            Some(argument) if argument.literal.is_some() && !argument.is_use => Look::Known(Same::No),
            // `static NAME: u8` can be there for a macro, too.
            Some(argument) if !argument.can_be_use(&moved.now) => Look::Declared(at),
            Some(argument) if argument.literal.is_some() => Look::Captured(at),
            _ => self.look(moved, &tree, at),
        };
        let look = |at: usize| self.look_in_macro((file, moved), (&tree, &macros), at).unwrap_or_else(|| look(at));
        let looks: Vec<((Place, Place), Look)> = found.into_iter().map(|(span, at)| (span, look(at))).collect();
        let name = |look: &Look| match *look {
            Look::Name(at) | Look::IfKnown(at) | Look::Pattern(at) => Some(at),
            _ => None,
        };
        let owner = |look: &Look| if let Look::PartOf(at) = *look { at } else { None };
        let captured = |look: &Look| if let Look::Captured(at) = *look { Some(at) } else { None };
        let names: Vec<usize> = looks.iter().filter_map(|(_, look)| name(look)).collect();
        let mut targets = self.texts.targets(file, None, (&names, false)).into_iter();
        let names: Vec<usize> = looks.iter().filter_map(|(_, look)| owner(look)).collect();
        let mut owners = self.texts.targets(file, None, (&names, true)).into_iter();
        let names: Vec<usize> = looks.iter().filter_map(|(_, look)| captured(look)).collect();
        let text = if names.is_empty() { String::new() } else { macros.without_strings(&moved.now) };
        let mut in_strings = self.texts.targets(file, Some(&text), (&names, false)).into_iter();
        let (beside, text, through) = (OnceCell::new(), OnceCell::new(), OnceCell::new());
        let through = || {
            let beside = Some(beside.get_or_init(|| self.texts.crates_beside(file))).filter(|beside| !beside.is_empty())?;
            let text = text.get_or_init(|| text_of(&moved.now));
            Some(through.get_or_init(|| Through::new(self.texts, file, Parsed::new(text), beside)))
        };
        let mut told = |span: (Place, Place), look: Look| {
            let target = match look {
                Look::Captured(_) => in_strings.next().flatten(),
                Look::PartOf(at) => at.and_then(|_| owners.next()?),
                _ => name(&look).and_then(|_| targets.next()?),
            };
            match look {
                Look::Known(same) => same,
                Look::Name(at) => match target {
                    Some(target) => self.is_target(target, conv),
                    None => match through().and_then(|through| through.item(at)) {
                        Some(target) => self.is_target(target, conv),
                        None => self.unknown(file, &moved.now, at, in_macro(at).is_some()),
                    },
                },
                Look::Captured(_) => target.map_or(Same::Unknown, |target| self.is_target(target, conv)),
                Look::IfKnown(_) => target.map_or(Same::No, |target| self.is_target(target, conv)),
                Look::Pattern(at) => match target {
                    Some(target) => self.is_target(target, conv),
                    None => self.declares(file, moved, (span, at), conv),
                },
                Look::Member(at) => {
                    let member = self.texts.member(file, at).or_else(|| through()?.member(at));
                    member.map_or(Same::Unknown, |target| self.is_target(target, conv))
                }
                Look::PartOf(_) => target.map_or(Same::Unknown, |owner| self.is_part_of(owner)),
                Look::Declared(at) => self.declares(file, moved, (span, at), conv),
            }
        };
        looks.into_iter().map(|(span, look)| (span, told(span, look))).collect()
    }

    pub fn is_target(&self, found: Result<ResolvedDefinition<'_>, LiveLocation>, conv: &mut PositionConverter) -> Same {
        // What implements an item of a trait is found with that.
        let is_member = self.is_kind(&[DefKind::AssocFn, DefKind::AssocConst, DefKind::AssocTy]);
        let is_new = matches!(self.target, Target::New(new) if new.is_of_trait);
        let of_trait = || match &found {
            Err(place) => self.texts.of_trait(place),
            // The index has the implementation, and does not know the item of the trait.
            Ok(def) if is_new => self.texts.of_trait(&self.texts.place_now(def)?),
            Ok(_) => None,
        };
        Same::from(self.is_itself(&found, conv) || is_member && self.is_of_trait() && of_trait().is_some_and(|item| self.is_itself(&item, conv)))
    }

    fn is_itself(&self, found: &Result<ResolvedDefinition<'_>, LiveLocation>, conv: &mut PositionConverter) -> bool {
        match (found, self.target) {
            (Ok(def), Target::Indexed(target, places, items)) => {
                self.is_item(def, target) || places.contains(&place_of(def, conv)) || items.as_ref().is_some_and(|items| items.has_definition(self.texts.ws, def))
            }
            (Err(place), Target::New(new)) => *place == new.place,
            _ => false,
        }
    }

    fn is_item(&self, def: &ResolvedDefinition<'_>, target: &ResolvedDefinition<'_>) -> bool {
        // `Point(1, 2)` names the struct too.
        let kind = |def: &ResolvedDefinition<'_>| match def.kind {
            DefKind::StructCtor => DefKind::Struct,
            DefKind::VariantCtor => DefKind::Variant,
            kind => kind,
        };
        kind(def) == kind(target) && self.texts.ws.full_path(def) == self.texts.ws.full_path(target)
    }

    pub fn is_kind(&self, kinds: &[DefKind]) -> bool {
        match self.target {
            Target::Indexed(target, ..) => kinds.contains(&target.kind),
            Target::New(new) => kinds.contains(&new.kind),
        }
    }

    /// Whether the name declared at `span` of `file`, at the byte `at`, is the one of the target: there, or on the line that its line became.
    fn declares(&self, file: &str, moved: &Moved, (span, at): ((Place, Place), usize), conv: &mut PositionConverter) -> Same {
        let is_there = match self.target {
            Target::New(New { place: new, .. }) => {
                let col = |line: &str| line[..byte_of(line, span.0 .1)].chars().count() as u32 + 1;
                let is_there = new.line == span.0 .0 + 1 && moved.now.lines().nth(span.0 .0 as usize).is_some_and(|line| col(line) == new.col);
                new.file.to_str() == Some(file) && is_there
            }
            Target::Indexed(_, places, _) => places.iter().any(|(of, start)| of == file && moved.line_now(start.0).is_none() && moved.name_now(*start) == Some(span)),
        };
        let declared = || self.texts.declared(file, &moved.now, at).or_else(|| self.texts.declaration(file, at));
        let declared = declared();
        // What an `impl` has for an item of a trait is a use of that.
        let of_trait = declared.as_ref().filter(|_| self.is_of_trait()).and_then(|item| self.texts.ws.find_trait_item_declaration(item.as_ref().ok()?));
        match declared {
            _ if of_trait.is_some_and(|of| self.is_itself(&Ok(of), conv)) => Same::Yes,
            _ if is_there => Same::Declared,
            Some(item) if self.is_itself(&item, conv) => Same::Declared,
            item => item.map_or(Same::No, |item| self.is_target(item, conv)),
        }
    }

    /// Whether the target is a part of `owner`: a field of a struct, a type of a trait.
    fn is_part_of(&self, owner: Result<ResolvedDefinition<'_>, LiveLocation>) -> Same {
        let (target, owner) = match (self.target, owner) {
            (Target::Indexed(target, ..), Ok(owner)) => (target, owner),
            (Target::New(New { of: Some(Ok(of)), .. }), Ok(owner)) => return Same::from(self.is_item(&owner, of)),
            (Target::New(New { of: Some(Err(of)), .. }), Err(owner)) => return Same::from(owner == *of),
            _ => return Same::No,
        };
        // In a function of `List<T>` a struct has the path `List<T>::made::Of`, and its field `List::<T>::made::Of::size`.
        let path = |def: &ResolvedDefinition<'_>| self.texts.ws.full_path(def).replace("::<", "<");
        Same::from(path(target).rsplit_once("::").is_some_and(|(of, _)| of == path(&owner)))
    }
}

impl From<bool> for Same {
    fn from(is_same: bool) -> Self {
        if is_same {
            Same::Yes
        } else {
            Same::No
        }
    }
}
