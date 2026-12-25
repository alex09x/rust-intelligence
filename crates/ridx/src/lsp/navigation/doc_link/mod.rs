/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the links of doc comments lead to. A path in one is looked up as in code at the place of the item that the comment is about: in the
//! text as it is now, by its module and imports, and `Self` is the type or the trait that the item is, or is in.

mod written;

use super::unsaved_name::UnsavedName;
use super::{live_db_for, primitive};
use crate::live::NameTarget;
use crate::lsp::protocol::PositionConverter;
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, WorkspaceIndex};
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, Token, TokenKind as T};
use serde_json::Value;
use written::{Docs, Kind, Path};

/// What a name in a link leads to.
pub(crate) enum Linked<'a> {
    Item(UnsavedName<'a>),
    /// The primitive type of this name, which no item declares.
    Primitive(String),
}

impl Linked<'_> {
    /// Where that is, as a location of the protocol.
    pub(super) fn location(&self, ws: &WorkspaceIndex, overlays: &OverlayManager, conv: &mut PositionConverter) -> Option<Value> {
        match self {
            Self::Item(name) => name.location(ws, overlays, conv),
            Self::Primitive(name) => primitive::location_of(name),
        }
    }
}

/// Whether the place at the 1-based `line` and character column `col` of `file` is in a link of a doc comment to an item.
pub(crate) fn is_at(overlays: &OverlayManager, conv: &mut PositionConverter, place: (&str, u32, u32)) -> bool {
    text_at(overlays, conv, place).is_some_and(|(text, at)| Docs::at(&text, &ridx_syntax::lex(&text), at).is_some_and(|docs| docs.path_at(at).is_some()))
}

/// What the name there leads to, `Some(None)` when that is not known or the comment has no link there. `None` for a place in no doc comment.
pub(crate) fn at<'a>(ws: &'a WorkspaceIndex, overlays: &OverlayManager, conv: &mut PositionConverter, place: (&str, u32, u32)) -> Option<Option<Linked<'a>>> {
    let (text, at) = text_at(overlays, conv, place)?;
    let docs = Docs::at(&text, &ridx_syntax::lex(&text), at)?;
    let Some(path) = docs.path_at(at) else { return Some(None) };
    let tree = ridx_syntax::parse(&text);
    let (scope, own_name) = scope(&tree, &docs);
    let lookup = Lookup::new(path, own_name.as_deref(), &imports_for_docs(&tree, scope));
    let live = live_db_for(ws);
    // What the first of the places stands for that is known.
    let item = |written: &str, places: &[u32]| {
        let mut live = live.lock().unwrap_or_else(|e| e.into_inner());
        let targets = live.name_targets_if_written(ws, place.0, scope as u32, written, places, Some(overlays)).unwrap_or_default();
        let known = |target: NameTarget| {
            let def = target.indexed.and_then(|(reader, number)| ws.definition_by_number(reader, number));
            (def.is_some() || target.place.is_some()).then_some(Linked::Item(UnsavedName { def, place: target.place }))
        };
        targets.into_iter().flatten().find_map(known)
    };
    let found = item(&lookup.written, &lookup.places).or_else(|| lookup.of_primitive.as_ref().and_then(|(written, place)| item(written, &[*place])));
    // A crate that the code does not name, as `std` in one with `#![no_std]`.
    let by_crate = || {
        let is_of_crate = lookup.path.split_once("::").is_some_and(|(first, _)| ws.has_crate(first));
        let def = is_of_crate.then(|| ws.find_definition_by_path(&lookup.path)).flatten()?;
        Some(Linked::Item(UnsavedName { def: Some(def), place: None }))
    };
    Some(found.or_else(by_crate).or(lookup.primitive.map(Linked::Primitive)))
}

/// The text of the file as it is now and the byte of the place in it, when a link can be there.
fn text_at(overlays: &OverlayManager, conv: &mut PositionConverter, (file, line, col): (&str, u32, u32)) -> Option<(String, usize)> {
    let open = overlays.get(file);
    let shown = match open {
        Some(open) => open.text[*open.line_starts.get(line.checked_sub(1)? as usize)?..].lines().next()?,
        None => conv.get_line(file, line)?,
    };
    let at = shown.char_indices().nth(col.checked_sub(1)? as usize).map_or(shown.len(), |(at, _)| at);
    let has_mark = shown.contains(['[', ']']) || shown.trim_start().starts_with("//");
    let text = open.map(|open| open.text.clone()).or_else(|| conv.text_of(file))?;
    // Most places are in code. A link can go over several lines, and those of `/** … */` have no mark.
    if !has_mark && !text.contains("/**") && !text.contains("/*!") {
        return None;
    }
    let start = text.split_inclusive('\n').take(line as usize - 1).map(str::len).sum::<usize>();
    Some((text, start + at))
}

/// The imports beside byte `at` that only the documentation has: `#[cfg(doc)] use crate::Made;`.
fn imports_for_docs(tree: &SyntaxTree<'_>, at: usize) -> String {
    let module = |node: NodeId| tree.ancestors(node).find(|&around| tree.kind(around) == K::Module);
    let here = tree.covering(at.min(tree.src.len().saturating_sub(1)));
    let around = std::iter::once(here).chain(tree.ancestors(here)).find(|&node| tree.kind(node) == K::Module && tree.range(node).start < at);
    let is_for_docs = |&item: &NodeId| {
        let of_docs = |attr: NodeId| {
            let words: Vec<&str> = tree.tokens_of(attr).iter().filter(|token| !token.is_trivia()).map(|token| token.text(tree.src)).collect();
            words.get(2) == Some(&"cfg") && words.contains(&"doc") && !words.contains(&"not")
        };
        tree.kind(item) == K::Use && module(item) == around && tree.children(item).any(|part| tree.kind(part) == K::Attr && of_docs(part))
    };
    let written = |item: NodeId| {
        let start = tree.own_tokens(item).find(|(_, token)| token.kind == T::Use).map(|(_, token)| token.start as usize);
        start.map(|start| tree.src[start..tree.range(item).end].to_string())
    };
    (0..tree.nodes.len() as u32).map(NodeId).filter(is_for_docs).filter_map(written).collect()
}

/// The byte where code sees what `docs` does: the end of the module, the `impl` or the trait around, so that everything there stays where it is.
/// And what `Self` is, when it is the name of an item.
fn scope(tree: &SyntaxTree<'_>, docs: &Docs<'_>) -> (usize, Option<String>) {
    let (place, own_name) = scope_at(tree, docs);
    let around = |at: usize| {
        let here = tree.covering(at.min(tree.src.len().saturating_sub(1)));
        let is_scope = |&node: &NodeId| matches!(tree.kind(node), K::Module | K::Impl | K::Trait | K::BlockExpr) && tree.range(node).start < at;
        std::iter::once(here).chain(tree.ancestors(here)).find(is_scope)
    };
    let end = match around(place) {
        None => Some(tree.src.len()).filter(|&end| around(end).is_none_or(|open| tree.kind(open) == K::BlockExpr)),
        // An item cannot stand behind the value of a block.
        Some(of) if tree.kind(of) == K::BlockExpr => None,
        Some(of) => Some(tree.range(of).end - 1).filter(|&end| end >= place && tree.src[end..].starts_with('}')),
    };
    (end.unwrap_or(place), own_name)
}

/// The byte where the item that `docs` is about starts, or what comes behind them in what they are in. And what `Self` is there, when it is the
/// name of that item.
fn scope_at(tree: &SyntaxTree<'_>, docs: &Docs<'_>) -> (usize, Option<String>) {
    let Some(next) = behind(&tree.tokens, docs) else { return (tree.src.len(), None) };
    if docs.is_inner {
        return (next, None);
    }
    let node = tree.covering(next);
    let is_item = |&node: &NodeId| tree.kind(node).is_item() || tree.kind(node) == K::MacroCall;
    let Some(item) = std::iter::once(node).chain(tree.ancestors(node)).find(is_item) else { return (next, None) };
    if tree.kind(item) == K::Impl {
        let members = tree.child(item, K::ItemList).map(|members| tree.range(members).start + 1);
        return (members.unwrap_or(next), None);
    }
    let around = tree.ancestors(item).find(|&node| matches!(tree.kind(node), K::Impl | K::Trait | K::Module | K::BlockExpr));
    let of = match around.map(|around| tree.kind(around)) {
        // The code there knows it.
        Some(K::Impl) => None,
        Some(K::Trait) => around,
        _ => Some(item).filter(|&item| matches!(tree.kind(item), K::Struct | K::Enum | K::Union | K::Trait | K::TypeAlias)),
    };
    let own_name = of.and_then(|of| tree.child(of, K::Name)).map(|name| tree.text(name).to_string());
    (tree.range(item).start, own_name)
}

/// The byte of the first token of code behind `docs` and the attributes of what they are about.
fn behind(tokens: &[Token], docs: &Docs<'_>) -> Option<usize> {
    let code: Vec<&Token> = tokens[tokens.partition_point(|token| (token.start as usize) < docs.end)..].iter().filter(|token| !token.is_trivia()).collect();
    let is = |at: usize, kind: T| code.get(at).is_some_and(|token| token.kind == kind);
    let mut at = 0;
    while is(at, T::Hash) && is(at + 1, if docs.is_inner { T::Bang } else { T::LBracket }) {
        let mut depth = 0;
        let end = (at..code.len()).find(|&i| {
            depth += i32::from(is(i, T::LBracket)) - i32::from(is(i, T::RBracket));
            is(i, T::RBracket) && depth == 0
        });
        at = end? + 1;
    }
    code.get(at).map(|token| token.start as usize)
}

/// A function that has the path of a link at each kind of place where a path stands in code, as a type, a value, the name of a field and a macro.
struct Lookup {
    /// The path as the index has it, when it starts with a crate.
    path: String,
    written: String,
    /// The bytes of the name asked about at the places for its kind, the first choice first.
    places: Vec<u32>,
    /// The name of a primitive type that the link can be about.
    primitive: Option<String>,
    /// The function for an item of a primitive type that code names in another way: `slice::iter` is `<[T]>::iter`.
    of_primitive: Option<(String, u32)>,
}

impl Lookup {
    /// `own_name`: what `Self` is, where the code does not know it. `imports`: those that the code does not have.
    fn new(path: Path, own_name: Option<&str>, imports: &str) -> Self {
        let is_word = |name: &str| matches!(name, "self" | "super" | "crate" | "Self");
        // As every edition reads it.
        let as_code = |name: &str| if is_word(name) { name.to_string() } else { format!("r#{}", raw_names::of_token(name)) };
        let mut names: Vec<String> = path.names.iter().map(|name| as_code(name)).collect();
        if let Some(own_name) = own_name.filter(|_| path.names[0] == "Self") {
            names[0] = as_code(own_name);
        }
        let last = names[names.len() - 1].clone();
        let all = format!("{}{}", if path.is_global { "::" } else { "" }, names.join("::"));
        let path_of_index = raw_names::of_bare(&path.names.join("::"));
        // The last line of a file can be a comment.
        let mut written = format!("\nfn r#doc() {{ {} ", imports.replace('\n', " "));
        let mut write = |before: &str, path: &str, behind: &str| {
            written.extend([before, path, behind]);
            (written.len() - behind.len() - last.len()) as u32
        };
        let (as_type, as_value) = (write("let _: ", &all, "; "), write("", &all, "; "));
        let as_field = all.strip_suffix(&format!("::{last}")).map(|of| write(&format!("let _ = {of} {{ "), &last, ": 0 }; "));
        let as_macro = write("", &all, "!(); ");
        written.push_str("} ");
        let places = match path.kind {
            Kind::Any => vec![Some(as_type), Some(as_value), as_field, Some(as_macro)],
            Kind::Type => vec![Some(as_type)],
            Kind::Value => vec![Some(as_value), as_field],
            Kind::Macro => vec![Some(as_macro)],
            Kind::Primitive => Vec::new(),
        };
        let can_be_primitive = matches!(path.kind, Kind::Any | Kind::Type | Kind::Primitive) && !path.is_global;
        let primitive = Some(&path.names[0]).filter(|name| can_be_primitive && path.names.len() == 1 && primitive::is_name(name)).cloned();
        let of_primitive = match (path.names[0].as_str(), path.names.len()) {
            ("slice", 2) => Some("<[u8]>"),
            ("array", 2) => Some("<[u8; 1]>"),
            ("pointer", 2) => Some("<*const u8>"),
            _ => None,
        };
        let of_primitive = of_primitive.map(|of| {
            let written = format!("\nfn r#doc() {{ {of}::{last}; }} ");
            let place = written.len() - "; } ".len() - last.len();
            (written, place as u32)
        });
        Self { path: path_of_index, written, places: places.into_iter().flatten().collect(), primitive, of_primitive }
    }
}
