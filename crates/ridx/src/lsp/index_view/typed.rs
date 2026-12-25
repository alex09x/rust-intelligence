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

use super::givers::place_in;
use super::places::{byte_of, byte_of_col, character_of, Place};
use super::Files;
use crate::live::{LiveLocation, NameTarget};
use crate::lsp::navigation::{live_db_for, type_definition_parse};
use crate::lsp::position_converter::{Moved, PositionConverter};
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use crate::overlay::macro_args::MacroArgs;
use crate::overlay::mapping::strip_trailing_whitespace_and_comments;
use crate::overlay::OverlayManager;
use ridx_format::workspace::navigation::Items;
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
use ridx_syntax::{use_leaves, NodeId, SyntaxKind as K, SyntaxTree, TokenKind};
use std::collections::HashSet;
use std::path::Path;

/// What the name asked about stands for.
pub(super) enum Target<'a> {
    /// An item of the index, with the places of the indexed texts that declare or use it, and what else is meant when it is: a macro can make
    /// an item where no text has it.
    Indexed(ResolvedDefinition<'a>, HashSet<(String, Place)>, Option<Items<'a>>),
    /// Something that new text declares, there: an item, or a variable or parameter.
    New(LiveLocation, bool),
}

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

fn file_of(def: &ResolvedDefinition<'_>) -> String {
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
                return field.filter(|found| found.as_ref().is_ok_and(|field| field.kind == DefKind::Field));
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
    fn targets(&self, file: &str, text: Option<&str>, (names, of_fields): (&[usize], bool)) -> Vec<Option<Result<ResolvedDefinition<'a>, LiveLocation>>> {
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

    /// What the index has where the name at `start` of the text of now was, and the line and column of that, from 1.
    fn before(&self, file: &str, moved: &Moved, start: Place) -> Option<(ResolvedDefinition<'a>, (u32, u32))> {
        let (start, _) = moved.name_before(start)?;
        let line = moved.indexed.lines().nth(start.0 as usize)?;
        let place = (start.0 + 1, line[..byte_of(line, start.1)].chars().count() as u32 + 1);
        Some((self.ws.find_definition_at(file, place.0, place.1)?, place))
    }

    pub fn known_target(&self, target: NameTarget) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        let def = target.indexed.and_then(|(reader, number)| self.ws.definition_by_number(reader, number));
        def.map(Ok).or_else(|| self.known(target.place?))
    }

    /// Whether `place` is on a line that the indexed text of its file does not have.
    pub fn is_new(&self, place: &LiveLocation) -> bool {
        place.file.to_str().and_then(|file| self.files.get(file)).is_some_and(|moved| moved.line_before(place.line - 1).is_none())
    }

    /// The definition that the index has at `place`, also when that is in the text of now and was there before.
    fn known(&self, place: LiveLocation) -> Option<Result<ResolvedDefinition<'a>, LiveLocation>> {
        let file = name_of(&place.file);
        if !place.live {
            return self.ws.find_definition_at(&file, place.line, place.col).map(Ok);
        }
        let before = self.files.get(&file).and_then(|moved| {
            let line = moved.now.lines().nth(place.line as usize - 1)?;
            let (def, before) = self.before(&file, moved, (place.line - 1, character_of(line, byte_of_col(line, place.col))))?;
            // `Point { x }` in a pattern names a field where it declares a variable.
            (def.kind != DefKind::Field || (def.start_line, def.start_col) == before).then_some(def)
        });
        let place = LiveLocation { file: file.into(), ..place };
        Some(before.ok_or(place))
    }
}

/// Whether the name at byte `at` is that of a field or a method behind a dot, and not behind a comment that ends with one.
fn is_member(text: &str, at: usize) -> bool {
    strip_trailing_whitespace_and_comments(&text[..at]).strip_suffix('.').is_some_and(|before| !before.ends_with('.'))
}

/// How it is told what a name in new text is.
pub(super) enum Look {
    Known(Same),
    /// By what it stands for.
    Name(usize),
    /// The same. It is another name when that is not known.
    IfKnown(usize),
    /// The same, for one in a string.
    Captured(usize),
    /// The same. It declares a variable when it stands for nothing.
    Pattern(usize),
    /// By the type of what is before the dot.
    Member(usize),
    /// By the item, named there, whose field or type it is.
    PartOf(Option<usize>),
    /// The name of a declaration.
    Declared(usize),
}

/// Whether what is of `kind` can be named outside of the item that declares it.
fn is_item(kind: DefKind) -> bool {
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
            Target::New(place, is_item) => {
                let of = place.file.to_string_lossy().into_owned();
                let crates: Vec<usize> = ws.reader_indices_for_file(&of);
                (of, is_item.then_some(crates))
            }
        };
        let (Some(crates), false) = (crates, of == file) else { return of == file };
        let here: Vec<usize> = ws.reader_indices_for_file(file);
        let name = |reader: &usize| ws.readers()[*reader].crate_name();
        let is_seen =
            |of: &usize| matches!(name(of), "core" | "alloc" | "std" | "proc_macro") || here.iter().any(|reader| name(reader) == name(of)) || ws.is_reader_in_dep_graph(&here, *of);
        here.is_empty() || crates.is_empty() || crates.iter().any(is_seen)
    }

    /// The places of `moved`, the file `file`, on lines that are new or changed and have the name: with what it is there.
    pub fn in_new_text(&self, file: &str, moved: &Moved, conv: &mut PositionConverter) -> Told {
        // The index has no line of a file that no crate compiles.
        let is_all = moved.is_same() && matches!(self.target, Target::New(..));
        self.told(file, moved, |line, _| is_all || moved.line_before(line).is_none(), conv)
    }

    /// The places of `moved`, the file `file`, that have the name and `is_asked` holds for, given the line from 0 and the column in
    /// characters from 1: with what the name is there.
    pub fn told(&self, file: &str, moved: &Moved, is_asked: impl Fn(u32, u32) -> bool, conv: &mut PositionConverter) -> Told {
        let mut found = Vec::new();
        let mut start = 0;
        for (number, line) in moved.now.split_inclusive('\n').enumerate() {
            let place = |at: usize| (number as u32, character_of(line, at));
            let names = raw_names::places(line, self.name).filter(|name| is_asked(number as u32, raw_names::columns(line, name).0));
            found.extend(names.map(|name| ((place(name.start), place(name.end)), start + name.start)));
            start += line.len();
        }
        if found.is_empty() {
            return Vec::new();
        }
        let (tree, macros) = (ridx_syntax::parse(&moved.now), MacroArgs::of(&moved.now));
        let is_name = |at: usize| ridx_syntax::token_at(&tree.tokens, at as u32).is_some_and(|token| tree.tokens[token].start as usize == at);
        let in_macro = |at: usize| macros.at(&raw_names::token_at(&moved.now, at)?);
        found.retain(|&(_, at)| is_name(at) || in_macro(at).is_some_and(|argument| argument.literal.is_some()));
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
        let mut told = |span: (Place, Place), look: Look| {
            let target = match look {
                Look::Captured(_) => in_strings.next().flatten(),
                Look::PartOf(at) => at.and_then(|_| owners.next()?),
                _ => name(&look).and_then(|_| targets.next()?),
            };
            match look {
                Look::Known(same) => same,
                Look::Name(_) | Look::Captured(_) => target.map_or(Same::Unknown, |target| self.is_target(target, conv)),
                Look::IfKnown(_) => target.map_or(Same::No, |target| self.is_target(target, conv)),
                Look::Pattern(at) => match target {
                    Some(target) => self.is_target(target, conv),
                    None => self.declares(file, moved, (span, at), conv),
                },
                Look::Member(at) => self.texts.member(file, at).map_or(Same::Unknown, |target| self.is_target(target, conv)),
                Look::PartOf(_) => target.map_or(Same::Unknown, |owner| self.is_part_of(owner)),
                Look::Declared(at) => self.declares(file, moved, (span, at), conv),
            }
        };
        looks.into_iter().map(|(span, look)| (span, told(span, look))).collect()
    }

    fn look(&self, moved: &Moved, tree: &SyntaxTree<'_>, at: usize) -> Look {
        let node = tree.covering(at);
        let above: Vec<K> = std::iter::once(node).chain(tree.ancestors(node)).map(|n| tree.kind(n)).take(5).collect();
        let is_in = |kind: K| above.contains(&kind);
        let start = |node: Option<NodeId>| node.map(|node| tree.range(node).start);
        let is_alone = || {
            let of = tree.ancestors(node).find(|&n| tree.kind(n) == K::RecordExprField);
            of.is_some_and(|field| tree.own_tokens(field).all(|(_, token)| token.kind != TokenKind::Colon))
        };
        // The struct of the braces that a field stands in.
        let field = || {
            let of = tree.ancestors(node).find(|&n| matches!(tree.kind(n), K::RecordExpr | K::RecordPat)).and_then(|record| tree.child(record, K::Path));
            let of = of.and_then(|path| tree.children(path).last());
            if self.is_kind(&[DefKind::Field]) {
                Look::PartOf(start(of))
            } else {
                Look::Known(Same::No)
            }
        };
        match above.as_slice() {
            // `Item` of `Iterator<Item = u8>`.
            [K::Name, K::AssocTypeArg, ..] => Look::PartOf(start(tree.ancestors(node).find(|&n| tree.kind(n) == K::PathSegment))),
            [K::Name, K::IdentPat, ..] if !is_in(K::RecordPatField) => Look::Pattern(at),
            [K::Name, K::IdentPat, ..] | [K::RecordExprField | K::RecordPatField, ..] => field(),
            // `Foo { name }` is the field and the variable.
            [K::PathSegment, K::Path, K::PathExpr, K::RecordExprField, ..] if self.is_kind(&[DefKind::Field]) && is_alone() => field(),
            _ if is_member(&moved.now, at) => Look::Member(at),
            // The fields of a struct and the variants of an enum are not parsed.
            [K::Name, ..] | [K::TokenTree, K::Struct | K::Enum | K::Union, ..] => Look::Declared(at),
            _ if is_in(K::Attr) && !self.is_kind(&[DefKind::Macro, DefKind::Mod]) => Look::Known(Same::No),
            // Behind `as` it is the item in front.
            _ => {
                let item = std::iter::once(node).chain(tree.ancestors(node)).find(|&n| tree.kind(n) == K::Use);
                let leaves = item.map(|item| use_leaves(tree, item)).unwrap_or_default();
                let given = leaves.iter().find(|leaf| leaf.alias.as_ref().is_some_and(|alias| alias.start == at)).and_then(|leaf| leaf.path.last());
                Look::Name(given.map_or(at, |item| item.start))
            }
        }
    }

    pub fn is_target(&self, found: Result<ResolvedDefinition<'_>, LiveLocation>, conv: &mut PositionConverter) -> Same {
        match (found, self.target) {
            (Ok(def), Target::Indexed(target, places, items)) => {
                Same::from(self.is_item(&def, target) || places.contains(&place_of(&def, conv)) || items.as_ref().is_some_and(|items| items.has_definition(self.texts.ws, &def)))
            }
            (Err(place), Target::New(new, _)) => Same::from(place == *new),
            _ => Same::No,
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
        matches!(self.target, Target::Indexed(target, ..) if kinds.contains(&target.kind))
    }

    /// Whether the name declared at `span` of `file`, at the byte `at`, is the one of the target: there, or on the line that its line became.
    fn declares(&self, file: &str, moved: &Moved, (span, at): ((Place, Place), usize), conv: &mut PositionConverter) -> Same {
        let is_it = match self.target {
            Target::New(new, _) => {
                let col = |line: &str| line[..byte_of(line, span.0 .1)].chars().count() as u32 + 1;
                new.file.to_str() == Some(file) && new.line == span.0 .0 + 1 && moved.now.lines().nth(span.0 .0 as usize).is_some_and(|line| col(line) == new.col)
            }
            Target::Indexed(_, places, _) => {
                places.iter().any(|(of, start)| of == file && moved.line_now(start.0).is_none() && moved.name_now(*start) == Some(span))
                    || self.texts.declared(file, &moved.now, at).is_some_and(|item| self.is_target(item, conv) == Same::Yes)
            }
        };
        if is_it {
            Same::Declared
        } else {
            Same::No
        }
    }

    /// Whether the target is a part of `owner`: a field of a struct, a type of a trait.
    fn is_part_of(&self, owner: Result<ResolvedDefinition<'_>, LiveLocation>) -> Same {
        let (Target::Indexed(target, ..), Ok(owner)) = (self.target, owner) else { return Same::No };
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
