/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where a name is written that a `use … as` gives (issue #116). The index has the uses of the item behind it, each with whether it is
//! written with the name of the item or with another one. Those with this name are it, in all files, with the `use` that gives it and
//! the imports that lead there. Two modules can give one item the same name, each for itself: then `alias_scopes` tells them apart.

use super::alias_scopes::Scopes;
use crate::lsp::protocol::PositionConverter;
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{canonicalize_cached, raw_names, WorkspaceIndex, WorkspaceReference, Written};
use ridx_syntax::{use_leaves, use_leaves_in_tokens, NodeId, SyntaxKind, SyntaxTree, UseLeaf};
use serde_json::{json, Value};
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

/// A file with the text that the index has.
pub(in crate::lsp) struct Text {
    pub file: String,
    pub text: String,
}

impl Text {
    fn of(file: &str, ov: &OverlayManager, conv: &mut PositionConverter) -> Option<Self> {
        let text = ov.get(file).map(|open| open.text.clone()).or_else(|| conv.text_of(file))?;
        Some(Self { file: file.to_string(), text })
    }

    /// The byte at a line and a column, in characters, from 1.
    pub fn byte_at(&self, line: u32, col: u32) -> Option<usize> {
        let start = std::iter::once(0).chain(self.text.match_indices('\n').map(|(end, _)| end + 1)).nth(line.checked_sub(1)? as usize)?;
        let text = self.text[start..].lines().next().unwrap_or_default();
        Some(start + text.char_indices().map(|(byte, _)| byte).chain([text.len()]).nth(col.checked_sub(1)? as usize)?)
    }

    /// The line and the column of `byte`, as [`Self::byte_at`] takes them.
    pub fn place_of(&self, byte: usize) -> (u32, u32) {
        let before = &self.text[..byte];
        let start = before.rfind('\n').map_or(0, |end| end + 1);
        (before.matches('\n').count() as u32 + 1, before[start..].chars().count() as u32 + 1)
    }

    /// The name at `name`, without the `r#` it is written with.
    pub fn plain(&self, name: &Range<usize>) -> &str {
        raw_names::of_token(&self.text[name.clone()])
    }
}

/// A `use` of one name, or a glob, and where it holds.
pub(in crate::lsp) struct Import {
    pub leaf: UseLeaf,
    /// The start of the block or the module around it.
    pub scope: usize,
}

impl Import {
    /// The name that it brings in.
    pub fn name(&self) -> Option<&Range<usize>> {
        self.leaf.alias.as_ref().or(self.leaf.path.last()).filter(|_| !self.leaf.is_glob)
    }
}

pub(in crate::lsp) struct Parsed<'t> {
    pub text: &'t Text,
    pub tree: SyntaxTree<'t>,
    pub imports: Vec<Import>,
    /// The names of the items that modules and blocks declare, each with the start of the module or the block.
    pub declared: Vec<(usize, Range<usize>)>,
    /// The text as a document, for its variables.
    pub document: OnceCell<DocumentOverlay>,
}

impl<'t> Parsed<'t> {
    pub fn new(text: &'t Text) -> Self {
        let tree = ridx_syntax::parse(&text.text);
        let mut parsed = Self { text, tree, imports: Vec::new(), declared: Vec::new(), document: OnceCell::new() };
        parsed.declared = parsed.tree.descendants(parsed.tree.root()).filter_map(|node| parsed.declares(node)).collect();
        let items: Vec<_> = parsed.tree.descendants(parsed.tree.root()).filter(|&node| matches!(parsed.tree.kind(node), SyntaxKind::Use | SyntaxKind::MacroCall)).collect();
        for item in items {
            let scope = parsed.scopes_around(parsed.tree.range(item).start)[0].0;
            let leaves = if parsed.tree.kind(item) == SyntaxKind::Use { use_leaves(&parsed.tree, item) } else { use_leaves_in_tokens(&parsed.tree, item) };
            parsed.imports.extend(leaves.into_iter().map(|leaf| Import { leaf, scope }));
        }
        parsed
    }

    /// The name that `node` declares in the module or the block around it, with the start of that.
    fn declares(&self, node: NodeId) -> Option<(usize, Range<usize>)> {
        use SyntaxKind as K;
        if !matches!(self.tree.kind(node), K::Fn | K::Struct | K::Enum | K::Union | K::Trait | K::TypeAlias | K::Const | K::Static | K::Module) {
            return None;
        }
        // One of an `impl` or a trait is no name of its module.
        let of = self.tree.parent(node).filter(|&of| self.tree.kind(of) == K::ItemList).and_then(|items| self.tree.parent(items));
        let name = self.tree.child(node, K::Name).filter(|_| of.is_none_or(|of| self.tree.kind(of) == K::Module))?;
        Some((self.scopes_around(self.tree.range(node).start)[0].0, self.tree.range(name)))
    }

    /// The starts of the names with `::` in front of the one at `byte`.
    pub fn path_before(&self, byte: usize) -> Vec<usize> {
        let (mut names, mut before) = (Vec::new(), &self.text.text[..byte]);
        while let Some(path) = before.trim_end().strip_suffix("::").map(str::trim_end) {
            let Some(name) = raw_names::token_at(path, path.len()) else { break };
            names.insert(0, name.start);
            before = &path[..name.start];
        }
        names
    }

    /// The blocks around `byte` up to the module, each by its start and with whether it is that module.
    pub fn scopes_around(&self, byte: usize) -> Vec<(usize, bool)> {
        let (tree, node) = (&self.tree, self.tree.covering(byte));
        let mut scopes = Vec::new();
        for node in std::iter::once(node).chain(tree.ancestors(node)) {
            let is_module = match tree.kind(node) {
                SyntaxKind::BlockExpr => false,
                SyntaxKind::ItemList if tree.parent(node).is_some_and(|parent| tree.kind(parent) == SyntaxKind::Module) => true,
                _ => continue,
            };
            // The brace itself is around the block.
            let start = tree.range(node).start;
            if start < byte {
                scopes.push((start, is_module));
                if is_module {
                    return scopes;
                }
            }
        }
        scopes.push((0, true));
        scopes
    }
}

/// The ranges of a name, by the files that have it.
pub(super) type Places = BTreeMap<String, Vec<Value>>;

/// Where the name at a line and a column of `file` is written, when a `use … as` gives it. An error when that cannot be told.
pub(super) fn of_name_at(ws: Option<&WorkspaceIndex>, at: (&str, u32, u32), ov: &OverlayManager, conv: &mut PositionConverter) -> Option<Result<Places, String>> {
    // The index knows the texts that it was made from.
    let ws = ws.filter(|_| !ov.get(at.0).is_some_and(|open| open.is_dirty()));
    match ws.and_then(|ws| places(ws, at, ov, conv)) {
        None if ws.is_some_and(|ws| is_known(ws, at, ov, conv)) => None,
        None => places_in_text(at, ov, conv).map(Ok),
        found => found,
    }
}

/// Whether a `use … as` gives the name at a line and a column of `file`. An error when nothing in the workspace gives it, as where
/// `Cargo.toml` or a dependency does. The other files can be edited, so their places are not looked at.
pub(super) fn is_given_at(ws: Option<&WorkspaceIndex>, at: (&str, u32, u32), ov: &OverlayManager, conv: &mut PositionConverter) -> Result<bool, String> {
    let ws = ws.filter(|_| !ov.get(at.0).is_some_and(|open| open.is_dirty()));
    let by_index = |ws: &WorkspaceIndex, conv: &mut PositionConverter| {
        let asked = Text::of(at.0, ov, conv)?;
        let word = raw_names::token_at(&asked.text, asked.byte_at(at.1, at.2)?)?;
        let (_, uses) = uses_of(ws, &asked, &word)?;
        let name = asked.plain(&word).to_string();
        let gives_it = |text: &Text| Parsed::new(text).imports.iter().any(|import| import.leaf.alias.as_ref().is_some_and(|alias| text.plain(alias) == name));
        let mut texts = Texts { texts: Vec::new(), numbers: HashMap::new(), name: &name };
        let asked = texts.add(asked);
        let mut others = uses.iter().filter(|r| !ws.is_external_path(&r.resolved_path()));
        let is_given = gives_it(&texts.texts[asked])
            || others.any(|r| {
                let known = texts.texts.len();
                texts.number_of(r.resolved_path(), ov, conv).is_some_and(|number| number == known && gives_it(&texts.texts[number]))
            });
        Some(if is_given { Ok(true) } else { Err(not_given(&name)) })
    };
    if let Some(answer) = ws.and_then(|ws| by_index(ws, conv)) {
        return answer;
    }
    Ok(!ws.is_some_and(|ws| is_known(ws, at, ov, conv)) && places_in_text(at, ov, conv).is_some())
}

pub(in crate::lsp) fn not_given(name: &str) -> String {
    format!("Cannot rename `{name}`: no `use … as {name}` in the workspace gives this name")
}

/// Whether the index has something else at this place.
fn is_known(ws: &WorkspaceIndex, (file, line, col): (&str, u32, u32), ov: &OverlayManager, conv: &mut PositionConverter) -> bool {
    let Some(text) = Text::of(file, ov, conv) else { return false };
    let Some(word) = text.byte_at(line, col).and_then(|byte| raw_names::token_at(&text.text, byte)) else { return false };
    ws.is_known_at(&ws.resolved_reader_file_ids(file), text.place_of(word.start), text.plain(&word))
}

/// Where the name at a line and a column of `file` is written that a `use … as` gives. None of any other name. An error when it cannot be
/// told.
fn places(ws: &WorkspaceIndex, (file, line, col): (&str, u32, u32), ov: &OverlayManager, conv: &mut PositionConverter) -> Option<Result<Places, String>> {
    let asked = Text::of(file, ov, conv)?;
    let word = raw_names::token_at(&asked.text, asked.byte_at(line, col)?)?;
    let name = asked.plain(&word).to_string();
    let (start, uses) = uses_of(ws, &asked, &word)?;

    let mut texts = Texts { texts: Vec::new(), numbers: HashMap::new(), name: &name };
    texts.add(asked);
    let mut known: HashMap<(usize, usize), Written> = HashMap::new();
    for r in uses.iter().filter(|r| !ws.is_external_path(&r.resolved_path())) {
        let Some(number) = texts.number_of(r.resolved_path(), ov, conv) else { continue };
        known.extend(texts.texts[number].byte_at(r.span.start_line(), r.span.start_col()).map(|byte| ((number, byte), r.written)));
    }
    let files: Vec<Parsed<'_>> = texts.texts.iter().map(Parsed::new).collect();
    let places = Scopes::new(ws, &files, &name, &known).places_of((0, start));
    let is_asked = places.as_ref().map_or(true, |places| places.contains(&(0, word.start)));
    is_asked.then(|| places.map(|places| by_file(&files, places)))
}

/// The place of the name `word` or of what gives it, and the uses of its item. None of an item's own name.
fn uses_of<'w>(ws: &'w WorkspaceIndex, asked: &Text, word: &Range<usize>) -> Option<(usize, Vec<WorkspaceReference<'w>>)> {
    let (line, col) = asked.place_of(word.start);
    match ws.has_another_name_at(&asked.file, line, col) {
        true => Some((word.start, ws.references_of_name_at(&asked.file, line, col))),
        false => given_to(ws, asked, word),
    }
}

/// What the text has the name `word` from, where the index does not know it: behind `as`, in the body of a macro, in code that a `#[cfg]`
/// leaves out. The place of the name in the `use`, and the uses of its item.
fn given_to<'w>(ws: &'w WorkspaceIndex, asked: &Text, word: &Range<usize>) -> Option<(usize, Vec<WorkspaceReference<'w>>)> {
    let (parsed, name) = (Parsed::new(asked), asked.plain(word));
    let imports = match parsed.imports.iter().find(|import| import.leaf.alias.as_ref() == Some(word)) {
        Some(import) => vec![import],
        None if ws.is_known_at(&ws.resolved_reader_file_ids(&asked.file), asked.place_of(word.start), name) => return None,
        None => {
            let path = parsed.path_before(word.start);
            let words: Vec<&str> = path.iter().filter_map(|&start| Some(&asked.text[raw_names::token_at(&asked.text, start)?])).collect();
            let module = match words.as_slice() {
                [] => None,
                ["self"] => parsed.scopes_around(word.start).last().map(|&(module, _)| module),
                ["crate"] if ws.module_paths_of_file(&asked.file).iter().any(|(path, _)| !path.contains("::")) => Some(0),
                _ => return None,
            };
            let is_there = |import: &&Import| Some(import.scope) == module && import.name().is_some_and(|own| asked.plain(own) == name);
            if module.is_none() {
                parsed.closest_imports(name, word.start)
            } else {
                parsed.imports.iter().filter(is_there).collect()
            }
        }
    };
    imports.into_iter().find_map(|import| {
        let item = import.leaf.path.last()?.start;
        let (line, col) = asked.place_of(item);
        let is_given = import.leaf.alias.is_some() || ws.has_another_name_at(&asked.file, line, col);
        let uses = if is_given { ws.references_of_name_at(&asked.file, line, col) } else { Vec::new() };
        (!uses.is_empty()).then(|| (import.leaf.alias.as_ref().map_or(item, |alias| alias.start), uses))
    })
}

/// The same by the text of `file` alone, which the index does not have so: it is being edited, or a `#[cfg]` leaves it out.
fn places_in_text((file, line, col): (&str, u32, u32), ov: &OverlayManager, conv: &mut PositionConverter) -> Option<Places> {
    let text = Text::of(file, ov, conv).filter(|text| text.text.contains("as"))?;
    let word = raw_names::token_at(&text.text, text.byte_at(line, col)?)?;
    let (name, files) = (text.plain(&word), [Parsed::new(&text)]);
    let given: Vec<usize> = files[0].closest_imports(name, word.start).iter().filter_map(|import| Some(import.leaf.alias.as_ref()?.start)).collect();
    let is_given = |import: &Import| import.leaf.alias.as_ref().is_some_and(|alias| given.contains(&alias.start));
    // `self::name` in the module of the `use`.
    let is_from_there = |path: &[usize]| {
        let is_self = |start: usize| raw_names::token_at(&text.text, start).is_some_and(|word| &text.text[word] == "self");
        let module = files[0].scopes_around(path[0]).last().map(|&(module, _)| module);
        path.iter().all(|&start| is_self(start)) && files[0].imports.iter().any(|import| is_given(import) && Some(import.scope) == module)
    };
    let places = files[0].same_name(name, is_given, is_from_there);
    places.contains(&word.start).then(|| by_file(&files, places.into_iter().map(|byte| (0, byte)).collect()))
}

fn by_file(files: &[Parsed<'_>], places: HashSet<(usize, usize)>) -> Places {
    let mut places = Vec::from_iter(places);
    places.sort_unstable();
    let mut found = Places::new();
    for (number, byte) in places {
        let text = files[number].text;
        let Some(name) = raw_names::token_at(&text.text, byte) else { continue };
        let position = |byte: usize| {
            let start = text.text[..byte].rfind('\n').map_or(0, |end| end + 1);
            json!({ "line": text.text[..byte].matches('\n').count(), "character": text.text[start..byte].encode_utf16().count() })
        };
        found.entry(text.file.clone()).or_default().push(json!({ "start": position(name.start), "end": position(name.end) }));
    }
    found
}

/// The files that have the name.
struct Texts<'n> {
    texts: Vec<Text>,
    /// By their paths without links. None of a file without the name.
    numbers: HashMap<PathBuf, Option<usize>>,
    name: &'n str,
}

impl Texts<'_> {
    fn add(&mut self, text: Text) -> usize {
        self.numbers.insert(canonicalize_cached(text.file.as_ref()), Some(self.texts.len()));
        self.texts.push(text);
        self.texts.len() - 1
    }

    fn number_of(&mut self, path: PathBuf, ov: &OverlayManager, conv: &mut PositionConverter) -> Option<usize> {
        let canon = canonicalize_cached(&path);
        if let Some(&number) = self.numbers.get(&canon) {
            return number;
        }
        self.numbers.insert(canon, None);
        let text = Text::of(path.to_str()?, ov, conv).filter(|text| raw_names::places(&text.text, self.name).next().is_some())?;
        Some(self.add(text))
    }
}
