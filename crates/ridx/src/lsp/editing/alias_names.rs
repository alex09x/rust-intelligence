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
use super::alias_uses::{is_about_crate, uses_of};
use crate::lsp::protocol::PositionConverter;
use crate::overlay::macro_args::MacroArgs;
use crate::overlay::{DocumentOverlay, OverlayManager};
use ridx_format::{canonicalize_cached, raw_names, RenameRefusal, WorkspaceIndex, Written};
use ridx_syntax::{leaf_of_extern_crate, use_leaves, use_leaves_in_tokens, NodeId, OwnedTree, SyntaxKind, SyntaxTree, UseLeaf};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// A file with the text that the index has.
pub(in crate::lsp) struct Text {
    pub file: String,
    pub text: String,
}

impl Text {
    pub fn of(file: &str, ov: &OverlayManager, conv: &mut PositionConverter) -> Option<Self> {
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
    /// Whether it is an `extern crate a as b;`, which gives the name to all modules when it is in the root.
    pub is_crate: bool,
}

impl Import {
    /// The name that it brings in.
    pub fn name(&self) -> Option<&Range<usize>> {
        self.leaf.alias.as_ref().or(self.leaf.path.last()).filter(|_| !self.leaf.is_glob)
    }
}

/// Something of its own, or what another one keeps.
pub(in crate::lsp) enum Kept<'t, T> {
    Own(T),
    Of(&'t T),
}

impl<T> std::ops::Deref for Kept<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        match self {
            Self::Own(own) => own,
            Self::Of(kept) => kept,
        }
    }
}

/// The names of the items that modules and blocks declare, each with the start of the module or the block.
type Declared = Vec<(usize, Range<usize>)>;

pub(in crate::lsp) struct Parsed<'t> {
    pub text: &'t Text,
    pub tree: Kept<'t, SyntaxTree<'t>>,
    pub imports: Kept<'t, Vec<Import>>,
    pub declared: Kept<'t, Declared>,
    /// The text as a document, for its variables.
    pub document: Kept<'t, OnceLock<DocumentOverlay>>,
}

/// A text that is asked about more than once, with what was read of it.
pub(in crate::lsp) struct ParsedText {
    text: Text,
    tree: OwnedTree,
    names: OnceLock<(Vec<Import>, Declared)>,
    macro_args: OnceLock<MacroArgs>,
    document: OnceLock<DocumentOverlay>,
}

impl ParsedText {
    pub fn new(file: &str, text: &str) -> Self {
        let tree = OwnedTree::new(Arc::new(text.to_string()), ridx_syntax::parse);
        let text = Text { file: file.to_string(), text: text.to_string() };
        Self { text, tree, names: OnceLock::new(), macro_args: OnceLock::new(), document: OnceLock::new() }
    }

    pub fn tree(&self) -> &SyntaxTree<'_> {
        self.tree.tree()
    }

    /// What the macro calls have between their brackets, as `read` finds it in the text.
    pub fn macro_args(&self, read: impl FnOnce(&str) -> MacroArgs) -> &MacroArgs {
        self.macro_args.get_or_init(|| read(&self.text.text))
    }

    pub fn parsed(&self) -> Parsed<'_> {
        let (imports, declared) = self.names.get_or_init(|| names_of(&self.text, self.tree()));
        Parsed { text: &self.text, tree: Kept::Of(self.tree()), imports: Kept::Of(imports), declared: Kept::Of(declared), document: Kept::Of(&self.document) }
    }
}

/// What `text` with the tree `tree` brings in and declares.
fn names_of(text: &Text, tree: &SyntaxTree<'_>) -> (Vec<Import>, Declared) {
    use SyntaxKind as K;
    let parsed = Parsed { text, tree: Kept::Of(tree), imports: Kept::Own(Vec::new()), declared: Kept::Own(Vec::new()), document: Kept::Own(OnceLock::new()) };
    let mut imports = Vec::new();
    for item in tree.descendants(tree.root()).filter(|&node| matches!(tree.kind(node), K::Use | K::MacroCall | K::ExternCrate)) {
        let (scope, kind) = (parsed.scopes_around(tree.range(item).start)[0].0, tree.kind(item));
        let leaves = match kind {
            K::Use => use_leaves(tree, item),
            K::ExternCrate => leaf_of_extern_crate(tree, item).into_iter().collect(),
            _ => use_leaves_in_tokens(tree, item),
        };
        imports.extend(leaves.into_iter().map(|leaf| Import { leaf, scope, is_crate: kind == K::ExternCrate }));
    }
    let declared = tree.descendants(tree.root()).filter_map(|node| parsed.declares(node)).collect();
    (imports, declared)
}

impl<'t> Parsed<'t> {
    pub fn new(text: &'t Text) -> Self {
        let tree = ridx_syntax::parse(&text.text);
        let (imports, declared) = names_of(text, &tree);
        Self { text, tree: Kept::Own(tree), imports: Kept::Own(imports), declared: Kept::Own(declared), document: Kept::Own(OnceLock::new()) }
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
        let (mut names, mut before) = (Vec::new(), self.code_before(byte));
        while let Some(path) = before.strip_suffix("::").map(|path| self.code_before(path.len())) {
            let path = without_arguments(path);
            let Some(name) = raw_names::token_at(path, path.len()) else { break };
            names.insert(0, name.start);
            before = self.code_before(name.start);
        }
        names
    }

    /// The text in front of `byte`, without the spaces and the comments that it ends with. One that `byte` is in can have a path too.
    fn code_before(&self, byte: usize) -> &'t str {
        let before = self.tree.tokens.partition_point(|token| token.range().start < byte);
        let last = self.tree.tokens[..before].iter().rfind(|token| !token.is_trivia() || token.range().end > byte);
        self.text.text[..last.map_or(0, |token| token.range().end.min(byte))].trim_end()
    }

    /// The name at the byte `at` with those in front of it, in the braces of a `use` too, and the byte that the first starts at.
    pub fn names_to(&self, at: usize) -> (Vec<&'t str>, usize) {
        let text = self.text;
        let of_import = |import: &'_ Import| {
            let last = import.leaf.path.iter().position(|name| name.start == at)?;
            Some((import.leaf.path[..=last].iter().map(|name| text.plain(name)).collect(), import.leaf.path[0].start))
        };
        let of_code = || {
            let starts: Vec<usize> = self.path_before(at).into_iter().chain([at]).collect();
            (starts.iter().filter_map(|&start| raw_names::token_at(&text.text, start)).map(|name| text.plain(&name)).collect(), starts[0])
        };
        self.imports.iter().find_map(of_import).unwrap_or_else(of_code)
    }

    /// The path of the item that `import` brings in: `one::fresh` of `one::fresh::{self}`.
    pub fn path_of(&self, import: &Import) -> Vec<&'t str> {
        let mut path: Vec<&str> = import.leaf.path.iter().map(|name| self.text.plain(name)).collect();
        if path.len() > 1 && path.last() == Some(&"self") {
            path.pop();
        }
        path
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
        let (_, uses) = uses_of(ws, &asked, &word, (ov, conv))?;
        let name = asked.plain(&word).to_string();
        let roots = if is_about_crate(ws, &uses) { ws.crate_root_files(&asked.file) } else { Vec::new() };
        let gives_it = |text: &Text| Parsed::new(text).imports.iter().any(|import| import.leaf.alias.as_ref().is_some_and(|alias| text.plain(alias) == name));
        let mut texts = Texts { texts: Vec::new(), numbers: HashMap::new(), name: &name };
        let asked = texts.add(asked);
        let mut others = uses.iter().map(|r| r.resolved_path()).filter(|file| !ws.is_external_path(file)).chain(roots);
        let is_given = gives_it(&texts.texts[asked])
            || others.any(|file| {
                let known = texts.texts.len();
                texts.number_of(file, ov, conv).is_some_and(|number| number == known && gives_it(&texts.texts[number]))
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
fn places(ws: &WorkspaceIndex, at: (&str, u32, u32), ov: &OverlayManager, conv: &mut PositionConverter) -> Option<Result<Places, String>> {
    places_from(ws, at, ov, conv, true)
}

/// The same. `is_first`: another place can tell more.
fn places_from(ws: &WorkspaceIndex, (file, line, col): (&str, u32, u32), ov: &OverlayManager, conv: &mut PositionConverter, is_first: bool) -> Option<Result<Places, String>> {
    let asked = Text::of(file, ov, conv)?;
    let word = raw_names::token_at(&asked.text, asked.byte_at(line, col)?)?;
    let name = asked.plain(&word).to_string();
    let (start, uses) = uses_of(ws, &asked, &word, (ov, conv))?;
    let is_crate = is_about_crate(ws, &uses);
    let roots = if is_crate { ws.crate_root_files(file) } else { Vec::new() };

    let mut texts = Texts { texts: Vec::new(), numbers: HashMap::new(), name: &name };
    texts.add(asked);
    let mut known: HashMap<(usize, usize), Written> = HashMap::new();
    for r in uses.iter().filter(|r| !ws.is_external_path(&r.resolved_path())) {
        let Some(number) = texts.number_of(r.resolved_path(), ov, conv) else { continue };
        known.extend(texts.texts[number].byte_at(r.span.start_line(), r.span.start_col()).map(|byte| ((number, byte), r.written)));
    }
    roots.into_iter().for_each(|root| _ = texts.number_of(root, ov, conv));
    let files: Vec<Parsed<'_>> = texts.texts.iter().map(Parsed::new).collect();
    // The index has nothing at the `a` of `extern crate a as b;`.
    for (number, file) in files.iter().enumerate().filter(|_| is_crate) {
        known.extend(file.imports.iter().filter(|import| import.is_crate).map(|import| ((number, import.leaf.path[0].start), Written::Name)));
    }
    let places = Scopes::new(ws, &files, &name, &known).places_of((0, start));
    // In a file of several crates the name stands for something of each: all of their uses are found from there.
    let is_shared = |place: &&(usize, usize)| place.0 != 0 && is_given_there(&files, place) && ws.are_several_at(&files[place.0].text.file);
    let giver = places.as_ref().ok().filter(|_| is_first).and_then(|places| places.iter().find(is_shared));
    if let Some(&(number, byte)) = giver {
        let (line, col) = files[number].text.place_of(byte);
        let found = places_from(ws, (&files[number].text.file, line, col), ov, conv, false);
        return found.or_else(|| Some(places.map(|places| by_file(&files, places))));
    }
    // A crate that has the name from one of these `use`s can have it at a place that was found to be another one's.
    let of_others = |places: &HashSet<(usize, usize)>| {
        let left = known.iter().filter(|(place, &written)| written == Written::OtherName && !places.contains(place) && is_name_at(&files, place, &name));
        let conflicts = left.filter(|(place, _)| {
            let given = Scopes::new(ws, &files, &name, &known).places_of(**place).unwrap_or_default();
            let (file, (line, col)) = (&files[place.0].text.file, files[place.0].text.place_of(place.1));
            let givers = |places: &HashSet<(usize, usize)>| -> Vec<usize> {
                let of_text = places.iter().filter(|place| is_given_there(&files, place)).flat_map(|&(number, _)| ws.resolved_reader_file_ids(&files[number].text.file));
                of_text.map(|(idx, _)| idx).collect()
            };
            ws.is_given_apart(file, (line, col), &givers(places), &givers(&given))
        });
        conflicts.map(|(place, _)| (files[place.0].text.file.clone(), files[place.0].text.place_of(place.1).0)).min()
    };
    if let Some((file, line)) = places.as_ref().ok().and_then(of_others) {
        return Some(Err(RenameRefusal::NameInSharedFile { name: name.clone(), file, line, other: format!("another `use … as {name}`") }.message()));
    }
    let is_asked = places.as_ref().map_or(true, |places| places.contains(&(0, word.start)));
    let checked = |places: HashSet<(usize, usize)>| match check_shared(ws, &files, &name, &places) {
        Ok(()) => Ok(by_file(&files, places)),
        Err((_, refusal)) if !is_first => Err(refusal),
        // Its other crates have the name from a `use` of their own, and from there all of these are found.
        Err(((number, byte), refusal)) => {
            let (line, col) = files[number].text.place_of(byte);
            let found = places_from(ws, (&files[number].text.file, line, col), ov, conv, false).and_then(Result::ok);
            let asked = by_file(&files, HashSet::from([(0, word.start)]));
            let has_asked = |found: &Places| asked.iter().all(|(file, ranges)| found.get(file).is_some_and(|all| ranges.iter().all(|range| all.contains(range))));
            found.filter(has_asked).ok_or(refusal)
        }
    };
    is_asked.then(|| places.and_then(checked))
}

fn is_name_at(files: &[Parsed<'_>], &(number, byte): &(usize, usize), name: &str) -> bool {
    let text = files[number].text;
    raw_names::token_at(&text.text, byte).is_some_and(|token| text.plain(&token) == name)
}

/// Whether the `use` of one of `files` gives the name at a byte.
fn is_given_there(files: &[Parsed<'_>], &(number, byte): &(usize, usize)) -> bool {
    files[number].imports.iter().any(|import| import.leaf.alias.as_ref().is_some_and(|alias| alias.start == byte))
}

/// Refuses to change one of `places` where another crate that compiles the file has something else of the name `name`, or has it from a `use` that is not
/// among them. The refusal comes with the place.
fn check_shared(ws: &WorkspaceIndex, files: &[Parsed<'_>], name: &str, places: &HashSet<(usize, usize)>) -> Result<(), ((usize, usize), String)> {
    let givers = places.iter().filter(|place| is_given_there(files, place)).flat_map(|&(number, _)| ws.resolved_reader_file_ids(&files[number].text.file));
    let givers: Vec<usize> = givers.map(|(idx, _)| idx).collect();
    for &(number, byte) in places {
        let (file, (line, col)) = (&files[number].text.file, files[number].text.place_of(byte));
        if let Some(other) = ws.named_itself_at(file, line, col).or_else(|| ws.given_by_none_of(&givers, file, (line, col))) {
            return Err(((number, byte), RenameRefusal::NameInSharedFile { name: name.to_string(), file: file.clone(), line, other }.message()));
        }
    }
    Ok(())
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

/// `path` without the types in angle brackets that it ends with: `Thing` of `Thing::<Vec<u8>>`. Without a name in front of them it stays.
fn without_arguments(path: &str) -> &str {
    let (mut depth, mut before) = (0usize, None);
    for (at, c) in path.char_indices().rev() {
        match c {
            // The arrow of `fn() -> u8`.
            '>' if path[..at].ends_with('-') => {}
            '>' => depth += 1,
            '<' => depth = depth.saturating_sub(1),
            '{' | '}' | ';' => return path,
            _ => {}
        }
        if depth == 0 {
            before = (c == '<').then(|| path[..at].trim_end());
            break;
        }
    }
    let name = before.map(|before| before.strip_suffix("::").map_or(before, str::trim_end));
    name.filter(|name| raw_names::token_at(name, name.len()).is_some()).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_in_angle_brackets_are_no_part_of_a_path() {
        let cases = [
            ("one::Thing::<Vec<u8>>", "one::Thing"),
            ("Thing<u8>", "Thing"),
            ("Thing::<fn(u8) -> u8>", "Thing"),
            ("Thing", "Thing"),
            ("<Thing as Port>", "<Thing as Port>"),
            ("a > b", "a > b"),
            ("Thing::<{ 1 > 0 }>", "Thing::<{ 1 > 0 }>"),
        ];
        cases.into_iter().for_each(|(path, expected)| assert_eq!(without_arguments(path), expected));
    }

    #[test]
    fn the_names_in_front_of_one() {
        let cases = [
            ("fn f() { a::b::last(); }", "a b"),
            ("fn f() { a /* x:: */ :: // y::\n /* z */ b::/**/last(); }", "a b"),
            ("fn f() { a::/* b::last */ }", "b"),
            ("/// [`a::b::last`]\nfn f() {}", "a b"),
            ("fn f() { a::<u8> /* x */ ::last(); }", "a"),
            ("fn f() { a; /* b:: */ last(); }", ""),
        ];
        for (code, expected) in cases {
            let text = Text { file: String::new(), text: code.to_string() };
            let before = Parsed::new(&text).path_before(code.find("last").unwrap());
            let names: Vec<&str> = before.into_iter().filter_map(|start| raw_names::token_at(code, start)).map(|name| &code[name]).collect();
            assert_eq!(names.join(" "), expected, "{code}");
        }
    }
}
