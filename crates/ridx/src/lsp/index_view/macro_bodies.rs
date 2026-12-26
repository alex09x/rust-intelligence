/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a name in the body of a macro (`macro_rules!`) is where no compiled code tells: on a line that was edited since, and in a part that
//! no call in the workspace takes.

use super::look::Look;
use super::places::{byte_of, character_of, Place};
use super::target::Target;
use super::typed::{name_of, Same, Told, Uses};
use crate::lsp::position_converter::{Moved, PositionConverter};
use crate::overlay::macro_args::{is_label, MacroArgs};
use crate::overlay::mapping::strip_trailing_whitespace_and_comments;
use ridx_format::{raw_names, DefKind, WorkspaceIndex};
use ridx_syntax::name_res::{is_variable_in_macro, macro_bodies};
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, Token, TokenKind as T};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

/// The macro whose definition has the byte `at`, but for the name of the macro.
pub(super) fn macro_around(tree: &SyntaxTree<'_>, at: usize) -> Option<NodeId> {
    let node = tree.covering(at);
    let item = std::iter::once(node).chain(tree.ancestors(node)).find(|&node| tree.kind(node) == K::MacroRules)?;
    let is_name = tree.child(item, K::Name).is_some_and(|name| tree.range(name).contains(&at));
    (!is_name).then_some(item)
}

fn body_at<'t>(tree: &'t SyntaxTree<'_>, item: NodeId, at: usize) -> Option<&'t [Token]> {
    let has = |body: &&[Token]| body.first().zip(body.last()).is_some_and(|(first, last)| (first.start as usize..last.end as usize).contains(&at));
    macro_bodies(tree, item).into_iter().find(has)
}

/// What the index has of a name in the body of a macro.
pub(super) enum InBody {
    /// It stood for something in the code of a call, at this place of the indexed text.
    Known(Place),
    /// No compiled code tells what it is.
    Unused,
}

/// The name at byte `at` of `text`, the file `file` as it is now, if it is in the body of a macro. `moved`: the file has another text than the
/// indexed one.
pub(super) fn in_body(ws: &WorkspaceIndex, (file, moved): (&str, Option<&Moved>), text: &str, at: usize) -> Option<InBody> {
    if !text.contains("macro") {
        return None;
    }
    let tree = ridx_syntax::parse(text);
    body_at(&tree, macro_around(&tree, at)?, at)?;
    let start = text[..at].rfind('\n').map_or(0, |end| end + 1);
    let place = (text[..at].matches('\n').count() as u32, character_of(&text[start..], at - start));
    let before = moved.map_or(Some(place), |moved| Some(moved.name_before(place)?.0));
    let known = before.filter(|&before| is_known(ws, file, moved.map_or(text, |moved| &moved.indexed), before));
    Some(known.map_or(InBody::Unused, InBody::Known))
}

/// Whether the index knows what the name in the body of a macro stands for that starts at `place` of `text`, the file `file` as it was indexed.
fn is_known(ws: &WorkspaceIndex, file: &str, text: &str, place: Place) -> bool {
    let col = text.lines().nth(place.0 as usize).map(|line| line[..byte_of(line, place.1)].chars().count() as u32 + 1);
    col.is_some_and(|col| ws.is_known_in_macro(file, place.0 + 1, col))
}

/// Whether `before` ends with the path of a type, `Of::` or `T::`: what comes next is an item of that, and none of a module.
fn is_behind_type(before: &str) -> bool {
    let Some(path) = before.strip_suffix("::").map(str::trim_end) else { return false };
    let start = path.rfind(|c: char| !c.is_alphanumeric() && c != '_').map_or(0, |at| at + 1);
    path.ends_with('>') || path[start..].starts_with(char::is_uppercase) && !path[..start].ends_with('$')
}

/// Whether the byte `at` is in an item or a statement of `code` that has a `#[cfg(...)]`. What that leaves out of a build can name what is
/// not known here, and stays then.
fn is_conditional(code: &[Token], text: &str, at: usize) -> bool {
    let code: Vec<&Token> = code.iter().filter(|token| !token.is_trivia()).collect();
    let closing = |open: usize| {
        let mut depth = 0;
        (open..code.len()).find(|&i| {
            depth += i32::from(matches!(code[i].kind, T::LParen | T::LBracket | T::LBrace)) - i32::from(matches!(code[i].kind, T::RParen | T::RBracket | T::RBrace));
            depth == 0
        })
    };
    let is_cfg = |i: usize| code[i].kind == T::Hash && code.get(i + 1).is_some_and(|open| open.kind == T::LBracket) && code.get(i + 2).is_some_and(|name| name.text(text) == "cfg");
    (0..code.len()).filter(|&i| is_cfg(i)).any(|i| {
        let Some(mut next) = closing(i + 1).map(|close| close + 1) else { return false };
        // Up to the block or the semicolon that ends it.
        while let Some(token) = code.get(next) {
            match token.kind {
                T::LBrace | T::LParen | T::LBracket => {
                    let Some(close) = closing(next) else { break };
                    next = close;
                    if token.kind == T::LBrace {
                        break;
                    }
                }
                T::Semi | T::RBrace | T::RParen | T::RBracket => break,
                _ => {}
            }
            next += 1;
        }
        let end = code.get(next).map_or(text.len(), |token| token.end as usize);
        (code[i].start as usize..end).contains(&at)
    })
}

impl Uses<'_> {
    /// How it is told what the name at byte `at` is, when a macro is defined there.
    pub(super) fn look_in_macro(&self, (file, moved): (&str, &Moved), (tree, macros): (&SyntaxTree<'_>, &MacroArgs), at: usize) -> Option<Look> {
        let item = macro_around(tree, at)?;
        let text = &moved.now;
        let before = strip_trailing_whitespace_and_comments(&text[..at]);
        // What a call has to have there, and what it gives.
        let Some(body) = body_at(tree, item, at).filter(|_| !before.ends_with('$')) else { return Some(Look::Known(Same::No)) };
        if let Some(same) = self.before_edit(file, moved, at) {
            return Some(Look::Known(same));
        }
        let name = raw_names::token_at(text, at)?;
        if let Some(argument) = macros.at(&name).filter(|argument| argument.literal.is_some()) {
            return Some(if argument.is_use && self.can_be_captured() { Look::Captured(at) } else { Look::Known(Same::No) });
        }
        if let Some(of) = moved.shorthands().struct_in_macro(at).filter(|_| self.is_kind(&[DefKind::Field])) {
            return Some(Look::PartOf(Some(of)));
        }
        let rest = text[name.end..].trim_start();
        let is_called = rest.starts_with('(') || rest.starts_with("::<");
        let word = before.rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default();
        let is_optional = is_conditional(body, text, at);
        let is_any = |kinds: &[DefKind]| self.is_kind(kinds);
        let of_type = [DefKind::AssocFn, DefKind::AssocConst, DefKind::AssocTy];
        let is_member = before.ends_with('.') && !before.ends_with("..");
        // `&mut Config` and `*const Config` declare nothing.
        let is_of_pointer = || {
            let outer = strip_trailing_whitespace_and_comments(&before[..before.len() - word.len()]);
            let lifetime = outer.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
            outer.ends_with(['&', '*']) || lifetime.strip_suffix('\'').is_some_and(|before| before.trim_end().ends_with('&'))
        };
        let is_declared = match word {
            "mut" | "const" => !is_of_pointer(),
            _ => matches!(word, "fn" | "struct" | "enum" | "union" | "trait" | "type" | "static" | "mod" | "let" | "ref"),
        };
        // The type before a dot is up to a call, and a trait that the body implements can have what it declares.
        if is_member && is_any(&[if is_called { DefKind::AssocFn } else { DefKind::Field }]) || is_declared && is_any(&of_type) && self.is_of_trait() {
            return Some(Look::Known(if is_optional { Same::No } else { Same::Unknown }));
        }
        let is_behind_path = before.ends_with("::");
        let is_other = is_member
            || is_declared
            || is_any(&[DefKind::Field])
            || !is_behind_path && (is_any(&of_type) || is_label(&text[name.end..]) || is_variable_in_macro(body, text, self.name, at))
            || !is_any(&of_type) && !is_any(&[DefKind::Variant, DefKind::VariantCtor]) && is_behind_type(before)
            || rest.starts_with('!') != is_any(&[DefKind::Macro]);
        Some(match (is_other, is_optional) {
            (true, _) => Look::Known(Same::No),
            (false, true) => Look::IfKnown(at),
            (false, false) => Look::Name(at),
        })
    }

    /// Whether the target is an item of a trait, as the trait or an implementation has it.
    pub(super) fn is_of_trait(&self) -> bool {
        let target = match self.target {
            Target::Indexed(target, ..) => target,
            Target::New(new) => return new.is_of_trait,
        };
        let ws = self.texts.ws;
        // A macro can have the name of the trait that it makes.
        let is_trait = |of: &str| ws.find_definition_by_path(of).is_some_and(|of| ws.trait_over_derive(of).kind == DefKind::Trait);
        ws.find_trait_item_declaration(target).is_some() || ws.full_path(target).rsplit_once("::").is_some_and(|(of, _)| is_trait(of))
    }

    /// Whether a format string can name the target: a constant can stand in one.
    fn can_be_captured(&self) -> bool {
        self.is_kind(&[DefKind::Const, DefKind::Static]) || matches!(self.target, Target::New(new) if new.kind == DefKind::Local)
    }

    /// What the name at byte `at` of an edited line in the body of a macro was in the indexed text, if the index knows that.
    fn before_edit(&self, file: &str, moved: &Moved, at: usize) -> Option<Same> {
        let line = moved.now[..at].matches('\n').count() as u32;
        let start = moved.now[..at].rfind('\n').map_or(0, |end| end + 1);
        let (before, _) = moved.name_before((line, character_of(&moved.now[start..], at - start)))?;
        if !is_known(self.texts.ws, file, &moved.indexed, before) {
            return None;
        }
        Some(match self.target {
            Target::Indexed(_, places, _) => Same::from(places.contains(&(file.to_string(), before))),
            Target::New(..) => Same::No,
        })
    }

    /// The places of the name in the bodies of the macros of `file`, the text `moved`, that no compiled code tells anything of and whose
    /// lines were not edited, with what the name is there.
    pub fn in_unused_macros(&self, file: &str, moved: &Moved, conv: &mut PositionConverter) -> Told {
        let tree = ridx_syntax::parse(&moved.now);
        let known_in = self.texts.ws.resolved_reader_file_ids(file);
        // A macro that a `#[cfg(...)]` leaves out is in no index, as other code there.
        let is_compiled = |item: NodeId| {
            let Some(name) = tree.child(item, K::Name).map(|name| tree.range(name).start) else { return false };
            let start = moved.now[..name].rfind('\n').map_or(0, |end| end + 1);
            let place = (moved.now[..name].matches('\n').count() as u32, moved.now[start..name].chars().count() as u32 + 1);
            let before = moved.line_before(place.0);
            before.is_none_or(|line| {
                self.texts.ws.is_known_at(&known_in, (line + 1, place.1), raw_names::token_at(&moved.now, name).map_or("", |name| raw_names::of_token(&moved.now[name])))
            })
        };
        let mut places: HashSet<(u32, u32)> = HashSet::new();
        for (number, line) in moved.now.split_inclusive('\n').enumerate() {
            let number = number as u32;
            let Some(before) = moved.line_before(number) else { continue };
            for name in raw_names::places(line, self.name) {
                let at = line.as_ptr() as usize - moved.now.as_ptr() as usize + name.start;
                let col = raw_names::columns(line, &name).0;
                let is_in_body = || macro_around(&tree, at).is_some_and(|item| is_compiled(item) && body_at(&tree, item, at).is_some());
                if is_in_body() && !self.texts.ws.is_known_in_macro(file, before + 1, col) {
                    places.insert((number, col));
                }
            }
        }
        if places.is_empty() {
            return Vec::new();
        }
        self.told(file, moved, |line, col| places.contains(&(line, col)), conv)
    }
}

/// The names that the bodies of macros have, by the files of a workspace. Kept until another index is loaded, and longer for the files that
/// it has the same text of.
#[derive(Default)]
pub(super) struct NamesInMacros {
    of: Option<(u64, u64)>,
    files: HashMap<String, (u64, HashSet<String>)>,
}

impl NamesInMacros {
    /// The files of `ws` that have the name `name` in the body of a macro.
    pub fn files(&mut self, ws: &WorkspaceIndex, name: &str, conv: &mut PositionConverter) -> Vec<String> {
        let key = Some((ws.instance_id(), ws.generation()));
        if self.of != key {
            let mut before = std::mem::take(&mut self.files);
            for file in with_macros(ws) {
                let hash = ws.source_hash_for_file(&file).unwrap_or_default();
                let known = before.remove(&file).filter(|(known, _)| *known == hash && hash != 0);
                let names = known.map_or_else(|| conv.text_of(&file).map_or_else(HashSet::new, |text| names_in_bodies(&text)), |(_, names)| names);
                self.files.insert(file, (hash, names));
            }
            self.of = key;
        }
        let mut found: Vec<String> = self.files.iter().filter(|(_, (_, names))| names.contains(name)).map(|(file, _)| file.clone()).collect();
        found.sort();
        found
    }
}

fn names_in_bodies(text: &str) -> HashSet<String> {
    let tree = ridx_syntax::parse(text);
    let items = (0..tree.nodes.len() as u32).map(NodeId).filter(|&node| tree.kind(node) == K::MacroRules);
    let bodies = items.flat_map(|item| macro_bodies(&tree, item)).filter_map(|body| Some(body.first()?.start as usize..body.last()?.end as usize));
    bodies
        .flat_map(|body| raw_names::tokens(&text[body.clone()]).map(move |name| body.start + name.start..body.start + name.end))
        .map(|name| raw_names::of_token(&text[name]).to_string())
        .collect()
}

/// The files of the workspace that define macros.
fn with_macros(ws: &WorkspaceIndex) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    for (idx, reader) in ws.readers().iter().enumerate().filter(|&(idx, _)| !ws.is_reader_external(idx)) {
        let Some(root) = ws.source_root_at(idx).or(ws.workspace_root()) else { continue };
        let macros = reader.definitions().iter().filter(|def| DefKind::from(def.kind) == DefKind::Macro && !def.is_reexport());
        let files: BTreeSet<u32> = macros.map(|def| def.span().file_id()).collect();
        all.extend(files.into_iter().map(|file| name_of(&ridx_format::join_resolving_overlap(root, Path::new(reader.get_file(file))))));
    }
    all
}
