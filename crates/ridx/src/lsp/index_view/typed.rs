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
use super::look::{Look, OF_TYPES};
use super::places::{byte_of, byte_of_col, character_of, Place};
use super::target::{Item, Target};
use super::through_crates::Through;
use super::uses::is_external;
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
use std::collections::{BTreeSet, HashSet};
use std::path::Path;

/// What a name in new text is to the one asked about.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Same {
    Yes,
    /// Where it is declared.
    Declared,
    No,
    /// An item that no configuration can have in place of the target.
    Never,
    Unknown,
}

/// Places of a name, each with what it is there.
pub(super) type Told = Vec<((Place, Place), Same)>;

/// The name of a file as the documents of messages have it.
pub(super) fn name_of(path: &Path) -> String {
    let name = path.to_string_lossy();
    // Windows can write one path in several ways: `\\?\C:\src/lib.rs`.
    if path.is_absolute() && !cfg!(windows) {
        return name.into_owned();
    }
    uri_to_path(&path_to_uri(&name))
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
        self.target_beside((file, text), at, &self.macro_args(file, text))
    }

    /// The same, where `macros` are the calls of macros in `text`.
    fn target_beside(&self, (file, text): (&str, &str), at: usize, macros: &MacroArgs) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        let name = raw_names::token_at(text, at)?;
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
    pub fn targets_by_unit(&self, file: &str, text: Option<&str>, (names, of_fields): (&[usize], bool)) -> Vec<Option<Result<ResolvedDefinition<'a>, LiveLocation>>> {
        if names.is_empty() {
            return Vec::new();
        }
        let bytes: Vec<u32> = names.iter().map(|&at| at as u32).collect();
        let found = live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).name_targets_in(self.ws, file, text, (&bytes, of_fields), Some(self.now));
        let mut targets: Vec<_> = found.map_or_else(|| vec![None; names.len()], |found| found.into_iter().map(|target| self.known_target(target?)).collect());
        if !of_fields && text.is_none() {
            for (target, &at) in targets.iter_mut().zip(names) {
                if target.is_some() {
                    *target = self.with_derive(file, at, target.take());
                }
            }
        }
        targets
    }

    /// What the last name of `path` would stand for in front of `::`, were it written at the byte `at` of `file`, where an item can stand.
    pub fn if_written(&self, file: &str, at: usize, path: &str) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        let before = "\nfn r#written() { let _: ";
        let name = before.len() + raw_names::token_at(path, path.len())?.start;
        let live = live_db_for(self.ws);
        let mut live = live.lock().unwrap_or_else(|e| e.into_inner());
        let target = live.name_targets_if_written(self.ws, file, at as u32, &format!("{before}{path}::Of; }} "), &[name as u32], Some(self.now))?.pop()??;
        drop(live);
        self.known_target(target)
    }

    /// What the field or method at the byte `name` of `file` is.
    fn member(&self, file: &str, name: usize) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        if self.is_by_text_alone(file) {
            return None;
        }
        if let Some(def) = self.in_index(file, name) {
            return Some(Ok(def));
        }
        let target = live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).member_target(self.ws, file, name, Some(self.now));
        self.with_derive(file, name, target.and_then(|t| self.known_target(t)))
    }

    /// What the name at byte `at` of `text`, the file `file`, declares: a definition of the index, or the place itself.
    pub fn declared(&self, file: &str, text: &str, at: usize) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        if let Some(of) = self.declared_by_text(file) {
            return of.declared(file, at);
        }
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
        if let Some(of) = self.declared_by_text(file) {
            return of.declared(file, at);
        }
        let target = live_db_for(self.ws).lock().unwrap_or_else(|e| e.into_inner()).declaration_at(self.ws, file, at as u32, Some(self.now));
        self.known_target(target?)
    }

    /// What the index has where the name at `start` of the text of now was, and the line and column of that, from 1.
    pub fn before(&self, file: &str, moved: &Moved, start: Place) -> Option<(ResolvedDefinition<'a>, (u32, u32))> {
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
            // A module that new text has for a file which other crates compile.
            let module = || place.is_file().then(|| LiveLocation { file: file.as_str().into(), live: true, ..place.clone() });
            return self.ws.find_definition_at(&file, place.line, place.col).map(Ok).or_else(|| module().map(Err));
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

/// The bytes that the paths to the names in `looks` start at, in order. Without those in macros and behind a dot, which take another question.
fn path_starts(looks: &[((Place, Place), Look)], text: &str, is_in_macro: impl Fn(usize) -> bool) -> Vec<usize> {
    let starts = looks.iter().filter_map(|(_, look)| match *look {
        Look::Name(at) => Some(raw_names::path_start(text, at)).filter(|&start| start != at && !is_in_macro(start) && !is_member(text, start)),
        _ => None,
    });
    starts.collect::<BTreeSet<_>>().into_iter().collect()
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
    /// Whether the code of `file` can name the target: it is in the crate of that, or in one that uses the crate, or has a module since that can be any file.
    pub fn can_be_in(&self, file: &str) -> bool {
        // The index does not know what a crate uses that is known by its texts.
        if self.texts.files.get(file).is_some_and(|moved| moved.by_text.is_some()) {
            return true;
        }
        // A new target has no earlier imports to compare. Its #[path] can name another package's source.
        let has_new_module = || {
            self.texts.files.get(file).is_some_and(|moved| {
                (moved.is_unindexed && moved.now.contains("path") && moved.now.contains("mod")) || moved.changed_imports().is_some_and(|changed| changed.has_new_module)
            })
        };
        // Of a module each crate has its own.
        self.can_be_in_one(file, &self.texts.ws.readers_of_file(file)) || !self.is_kind(&[DefKind::Mod]) && has_new_module()
    }

    /// The same of a file that `here` are the units of.
    pub fn can_be_in_one(&self, file: &str, here: &[usize]) -> bool {
        let ws = self.texts.ws;
        let (of, crates) = match self.target {
            Target::Indexed(def, _, items) => {
                let crates = || items.as_ref().map_or_else(|| def.reader_idx.into_iter().collect(), |items| items.crates().to_vec());
                (file_of(def), is_item(def.kind).then(crates))
            }
            Target::New(new) => (new.place.file.to_string_lossy().into_owned(), is_item(new.kind).then(|| new.crates_in(ws).to_vec())),
        };
        let (Some(crates), false) = (crates, of == file) else { return of == file };
        let name = |reader: &usize| ws.readers()[*reader].crate_name();
        let is_seen =
            |of: &usize| matches!(name(of), "core" | "alloc" | "std" | "proc_macro") || here.iter().any(|reader| name(reader) == name(of)) || ws.is_reader_in_dep_graph(here, *of);
        here.is_empty() || crates.is_empty() || crates.iter().any(is_seen)
    }

    /// Whether code of the units `here` can name the target by another unit of its crate: the library that they use is not the one with its tests.
    pub fn is_in_library_of(&self, here: &[usize]) -> bool {
        let (ws, Target::Indexed(def, ..)) = (self.texts.ws, self.target) else { return false };
        let Some(own) = def.reader_idx.filter(|_| is_item(def.kind)) else { return false };
        let of = |unit: usize| (ws.readers()[unit].crate_name(), ws.source_root_at(unit));
        (0..ws.readers().len()).filter(|&unit| of(unit) == of(own)).any(|unit| ws.is_reader_in_dep_graph(here, unit))
    }

    /// The places of `moved`, the file `file`, on lines that are new or changed and have the name: with what it is there. Of a file that the index
    /// does not have those are all lines.
    pub fn in_new_text(&self, file: &str, moved: &Moved, conv: &mut PositionConverter) -> Told {
        let (crates, mut same_in_all) = (self.texts.ws.crates_sharing(file), HashSet::new());
        let mut seen = |span: (Place, Place), item: &Item<'_>| {
            if !self.can_differ(&crates, moved, item) {
                same_in_all.insert(span);
            }
        };
        let mut told = self.told_seeing(file, moved, |line, _| moved.is_new(line), conv, &mut seen);
        if !crates.is_empty() {
            let can_differ = told.iter().map(|(span, _)| *span).filter(|span| !same_in_all.contains(span)).collect();
            self.tell_in_other_crates((file, moved), &mut told, &can_differ, conv);
        }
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
        self.told_seeing(file, moved, is_asked, conv, &mut |_, _| {})
    }

    /// The same. `seen`: gets the items that the names were found to stand for.
    fn told_seeing(&self, file: &str, moved: &Moved, is_asked: impl Fn(u32, u32) -> bool, conv: &mut PositionConverter, seen: &mut dyn FnMut((Place, Place), &Item<'_>)) -> Told {
        let mut told = self.told_or_never(file, moved, is_asked, conv, seen);
        told.iter_mut().filter(|(_, same)| *same == Same::Never).for_each(|(_, same)| *same = Same::No);
        told
    }

    /// The same, with those apart that are [never](Same::Never) the target. `seen`: gets the items that the names were found to stand for.
    pub fn told_or_never(
        &self,
        file: &str,
        moved: &Moved,
        is_asked: impl Fn(u32, u32) -> bool,
        conv: &mut PositionConverter,
        seen: &mut dyn FnMut((Place, Place), &Item<'_>),
    ) -> Told {
        let Some((found, parsed)) = self.names((file, moved), is_asked) else { return Vec::new() };
        let (tree, macros) = (parsed.tree(), self.texts.macro_args_of(file, &parsed));
        let in_macro = |at: usize| macros.at(&raw_names::token_at(&moved.now, at)?);
        let field_of = |at: usize| moved.shorthands().struct_in_macro(at).filter(|_| self.is_kind(&[DefKind::Field]));
        let look = |at: usize| match in_macro(at) {
            _ if field_of(at).is_some() => Look::PartOf(field_of(at)),
            Some(argument) if argument.literal.is_some() && !argument.is_use => Look::Known(Same::No),
            // `static NAME: u8` can be there for a macro, too.
            Some(argument) if !argument.can_be_use(&moved.now) => Look::Declared(at),
            Some(argument) if argument.literal.is_some() => Look::Captured(at),
            _ => self.look(moved, tree, at),
        };
        let look = |at: usize| self.look_in_macro((file, moved), (tree, macros), at).unwrap_or_else(|| look(at));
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
        // The first names of the paths, which are asked for all at once: each question reads the whole file.
        let (starts, in_library) = (path_starts(&looks, &moved.now, |at| in_macro(at).is_some()), OnceCell::<Vec<bool>>::new());
        let is_external_there = |first: Option<Item<'_>>| first.is_some_and(|first| is_external(self.texts.ws, &first));
        let is_of_library = |start: usize| match starts.binary_search(&start) {
            Ok(number) => in_library.get_or_init(|| self.texts.targets(file, None, (&starts, false)).into_iter().map(is_external_there).collect())[number],
            Err(_) => is_external_there(self.texts.target_beside((file, &moved.now), start, macros)),
        };
        let mut told = |span: (Place, Place), look: Look| {
            // A macro can be called with the whole item.
            let is_own = matches!(self.target, Target::New(new) if new.is_at(file, moved, span.0));
            let target = match look {
                Look::Captured(_) => in_strings.next().flatten(),
                Look::PartOf(at) => at.and_then(|_| owners.next()?),
                _ => name(&look).and_then(|_| targets.next()?),
            };
            let mut is_it = |target: Item<'_>, conv: &mut PositionConverter| {
                seen(span, &target);
                self.is_target_or_never(target, conv)
            };
            match look {
                _ if is_own => Same::Declared,
                Look::Known(same) => same,
                Look::Name(at) => match target {
                    Some(target) => is_it(target, conv),
                    None => match through().and_then(|through| through.item(at)) {
                        Some(target) => is_it(target, conv),
                        None => self.unknown(&moved.now, at, in_macro(at).is_some(), is_of_library),
                    },
                },
                // No `"{new}"` has an item of a type.
                Look::Captured(_) if target.is_none() && self.is_kind(&OF_TYPES) => Same::No,
                Look::Captured(_) => target.map_or(Same::Unknown, |target| is_it(target, conv)),
                Look::IfKnown(_) => target.map_or(Same::No, |target| is_it(target, conv)),
                Look::Pattern(at) => match target {
                    Some(target) => is_it(target, conv),
                    None => self.declares(file, moved, (span, at), conv),
                },
                Look::Member(at) => {
                    let member = self.texts.member(file, at).or_else(|| through()?.member(at));
                    member.map_or_else(|| self.unknown_member(&moved.now, at, in_macro(at).is_some()), |target| is_it(target, conv))
                }
                Look::PartOf(_) => target.map_or(Same::Unknown, |owner| self.is_part_of(owner)),
                Look::Declared(at) => self.declares(file, moved, (span, at), conv),
            }
        };
        // The text has nothing that declares what a macro makes.
        let (is_made, target) = (OnceCell::new(), self.target);
        let is_made = || *is_made.get_or_init(|| matches!(target, Target::Indexed(def, ..) if self.texts.ws.is_made_alone(def)) && !self.is_declared_anew());
        let told = looks.into_iter().map(|(span, look)| (span, told(span, look)));
        let mut told: Told = told.map(|(span, same)| (span, if same == Same::Unknown && is_made() { Same::Yes } else { same })).collect();
        // A unit has what a macro makes of its call, and a text has not.
        if told.iter().any(|(_, same)| *same == Same::Yes) {
            let calls = self.texts.in_unknown_calls(file, tree);
            let is_in_call = |place: Place| {
                let at = super::byte_at(&moved.now, place);
                calls.iter().any(|call| call.contains(&at))
            };
            told.iter_mut().filter(|((start, _), same)| *same == Same::Yes && is_in_call(*start)).for_each(|(_, same)| *same = Same::Unknown);
        }
        told
    }
}
