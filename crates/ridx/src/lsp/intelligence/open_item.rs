/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An item that an open text declares otherwise than the index knows it, as a definition of the index is: with its path, and its place
//! in the text of now.

use super::hover_render::render_hover;
use crate::lsp::navigation::unsaved_name::UnsavedName;
use crate::lsp::protocol::PositionConverter;
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, DefKind, ResolvedDefinition, WorkspaceIndex};
use ridx_syntax::{parse, NodeId, SyntaxKind as K, SyntaxTree, TokenKind as T};
use serde_json::{json, Value};
use std::ops::Range;

/// The hover of the item, the member of one, the field or the variant whose name is at the 1-based `line` and `col` of the open file
/// `file`.
pub(super) fn hover(ws: &WorkspaceIndex, overlays: &OverlayManager, conv: &mut PositionConverter, file: &str, line: u32, col: u32) -> Option<Value> {
    with_item(ws, overlays, conv, file, (line, col), |item, conv| {
        let text = render_hover(item, None, None, None, ws, Some(overlays), conv)?;
        Some(json!({ "contents": { "kind": "markdown", "value": text } }))
    })
}

/// What `answer` makes of the item whose name is at the 1-based line and column `at` of the open file `file`.
pub(super) fn with_item<R>(
    ws: &WorkspaceIndex,
    overlays: &OverlayManager,
    conv: &mut PositionConverter,
    file: &str,
    at: (u32, u32),
    answer: impl FnOnce(&ResolvedDefinition<'_>, &mut PositionConverter) -> Option<R>,
) -> Option<R> {
    let (kind, path) = path_of(ws, overlays, conv, file, at)?;
    let item = ResolvedDefinition {
        name: path.rsplit("::").next()?,
        path: &path,
        kind,
        signature: None,
        file,
        start_line: at.0,
        start_col: at.1,
        end_line: at.0,
        end_col: at.1,
        is_macro_expansion: false,
        is_reexport: false,
        source_root: None,
        unit_key: None,
        reader_idx: ws.reader_index_for_file(file),
    };
    answer(&item, conv)
}

/// What is declared at the 1-based line and column `at` of the open file `file`, and its path as the index would write it:
/// `app::shapes::Shape::Square`, `<app::shapes::Shape as core::clone::Clone>::clone`.
fn path_of(ws: &WorkspaceIndex, overlays: &OverlayManager, conv: &mut PositionConverter, file: &str, at: (u32, u32)) -> Option<(DefKind, String)> {
    let document = overlays.get(file)?;
    let tree = parse(&document.text);
    let found = declared_at(&tree, document.line_char_col_to_byte(at.0, at.1))?;
    let mut named = |name: Range<usize>| {
        let (line, col) = document.byte_to_char_line_col(name.start);
        let path = match UnsavedName::at(ws, overlays, conv, file, line, col) {
            Some(UnsavedName { def: Some(def), .. }) => Some(ws.full_path(&def).into_owned()),
            Some(UnsavedName { place: Some(at), .. }) => at.file.to_str().and_then(|file| path_of(ws, overlays, conv, file, (at.line, at.col))).map(|(_, path)| path),
            _ => None,
        };
        // A type parameter or a primitive type.
        path.unwrap_or_else(|| raw_names::of_token(&document.text[name]).to_string())
    };
    let own = found.names.join("::");
    let path = match found.of_impl {
        Some((ty, Some(of_trait))) => format!("<{} as {}>::{own}", named(ty), named(of_trait)),
        Some((ty, None)) => format!("{}::{own}", named(ty)),
        None => ws.module_path_for_file(file).filter(|module| !module.is_empty()).map_or(own.clone(), |module| format!("{module}::{own}")),
    };
    Some((found.kind, path))
}

/// What a name declares in a text.
#[derive(Debug, PartialEq)]
struct Declared<'t> {
    kind: DefKind,
    /// The names of what is around it in the file, and its own as the last. Only its own when it is in an `impl`.
    names: Vec<&'t str>,
    /// Where the `impl` that it is in names its type, and its trait.
    of_impl: Option<(Range<usize>, Option<Range<usize>>)>,
}

fn declared_at<'t>(tree: &SyntaxTree<'t>, at: usize) -> Option<Declared<'t>> {
    let name = raw_names::token_at(tree.src, at)?;
    let node = tree.covering(name.start);
    let chain: Vec<NodeId> = std::iter::once(node).chain(tree.ancestors(node)).collect();
    let item = chain.iter().position(|&node| tree.kind(node).is_item())?;
    let name_of = |node: NodeId| tree.child(node, K::Name).map(|name| raw_names::of_token(tree.text(name)));
    let (own, outer) = (chain[item], chain.get(item + 2).copied());
    let outer = outer.filter(|&outer| matches!(tree.kind(outer), K::Impl | K::Trait));
    let mut names: Vec<&str> =
        chain[item + 1..].iter().rev().filter(|&&around| tree.kind(around) == K::Module || Some(around) == outer).filter_map(|&around| name_of(around)).collect();
    let is_own_name = tree.child(own, K::Name).is_some_and(|own| tree.range(own).start == name.start);
    let kind = match tree.kind(own) {
        _ if !is_own_name => {
            names.push(name_of(own)?);
            let (kind, variant) = part_of(tree, own, name.start)?;
            names.extend(variant);
            kind
        }
        K::Fn if outer.is_some() => DefKind::AssocFn,
        K::TypeAlias if outer.is_some() => DefKind::AssocTy,
        K::Const if outer.is_some() => DefKind::AssocConst,
        K::Fn => DefKind::Fn,
        K::TypeAlias => DefKind::TyAlias,
        K::Const => DefKind::Const,
        K::Static => DefKind::Static,
        K::Struct => DefKind::Struct,
        K::Union => DefKind::Union,
        K::Enum => DefKind::Enum,
        K::Trait => DefKind::Trait,
        _ => return None,
    };
    let of_impl = outer.filter(|&outer| tree.kind(outer) == K::Impl).map(|outer| header_of(tree, outer));
    if let Some(header) = of_impl {
        return Some(Declared { kind, names: vec![raw_names::of_token(&tree.src[name])], of_impl: Some(header?) });
    }
    names.push(raw_names::of_token(&tree.src[name]));
    Some(Declared { kind, names, of_impl: None })
}

/// Where the header of the `impl` names the type that it is for, and the trait.
fn header_of(tree: &SyntaxTree<'_>, node: NodeId) -> Option<(Range<usize>, Option<Range<usize>>)> {
    let name_in = |ty: NodeId| {
        let path = std::iter::once(ty).chain(tree.descendants(ty)).find(|&part| tree.kind(part) == K::Path)?;
        let last = tree.children(path).filter(|&part| tree.kind(part) == K::PathSegment).last()?;
        let name = tree.own_tokens(last).find(|(_, token)| matches!(token.kind, T::Ident | T::RawIdent))?.1;
        Some(name.start as usize..name.end as usize)
    };
    let types: Vec<NodeId> = tree.children(node).filter(|&part| tree.kind(part).is_type()).collect();
    let is_of_trait = tree.own_tokens(node).any(|(_, token)| token.kind == T::For);
    Some((name_in(*types.last()?)?, types.first().filter(|_| is_of_trait).and_then(|&of_trait| name_in(of_trait))))
}

/// Whether a field or a variant of the type `item` has its name at the byte `at`, and the variant that a field is in.
fn part_of<'t>(tree: &SyntaxTree<'t>, item: NodeId, at: usize) -> Option<(DefKind, Option<&'t str>)> {
    let tokens: Vec<_> = tree.tokens_of(tree.child(item, K::TokenTree)?).iter().filter(|token| !token.is_trivia()).collect();
    let (mut depth, mut variant) = (0, None);
    for (number, token) in tokens.iter().enumerate() {
        let next = tokens.get(number + 1).map(|next| next.kind);
        if token.start as usize == at {
            return match (tree.kind(item), depth) {
                (K::Enum, 1) if next != Some(T::Colon) => Some((DefKind::Variant, None)),
                (K::Enum, 2) | (K::Struct | K::Union, 1) if next == Some(T::Colon) => Some((DefKind::Field, variant)),
                _ => None,
            };
        }
        match token.kind {
            T::LBrace | T::LParen | T::LBracket => depth += 1,
            T::RBrace | T::RParen | T::RBracket => depth -= 1,
            T::Ident | T::RawIdent if depth == 1 && tree.kind(item) == K::Enum => variant = Some(raw_names::of_token(token.text(tree.src))),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_told_by_its_place_in_the_text() {
        let text = "mod inner {\n    pub struct One<T> { first: T, second: (u8, One<T>) }\n    impl<T> super::Tr for &One<T> {\n        type Out = u8;\n        fn get(&self) {}\n    }\n    impl One<u8> { const N: u8 = 1; }\n    enum Kind { Plain, With { part: u8 }, Of(One<u8>) }\n}\ntrait Tr {\n    type Out;\n    const LEN: usize = 1;\n}\nstatic S: u8 = 1;\nfn run(one: u8) { let two = one; }\n";
        let tree = parse(text);
        let told = |mark: &str| {
            let found = declared_at(&tree, text.find(&mark.replace('|', "")).unwrap() + mark.find('|').unwrap())?;
            let of_impl = found.of_impl.map(|(ty, of_trait)| format!("<{} as {}>::", &text[ty], of_trait.map_or("_", |name| &text[name])));
            Some((found.kind, of_impl.unwrap_or_default() + &found.names.join("::")))
        };
        let is = |kind, path: &str| Some((kind, path.to_string()));
        assert_eq!(told("struct |One"), is(DefKind::Struct, "inner::One"));
        assert_eq!([told("|first: T"), told("|second:")], [is(DefKind::Field, "inner::One::first"), is(DefKind::Field, "inner::One::second")]);
        assert_eq!([told("type |Out = u8"), told("fn |get")], [is(DefKind::AssocTy, "<One as Tr>::Out"), is(DefKind::AssocFn, "<One as Tr>::get")]);
        assert_eq!(told("const |N"), is(DefKind::AssocConst, "<One as _>::N"));
        assert_eq!(
            [told("|Plain,"), told("|Of("), told("|part")],
            [is(DefKind::Variant, "inner::Kind::Plain"), is(DefKind::Variant, "inner::Kind::Of"), is(DefKind::Field, "inner::Kind::With::part")]
        );
        assert_eq!([told("const |LEN"), told("static |S"), told("fn |run")], [is(DefKind::AssocConst, "Tr::LEN"), is(DefKind::Static, "S"), is(DefKind::Fn, "run")]);
        // Types that are only named, parameters and variables.
        assert_eq!(["first: |T", "Of(|One", "run(|one", "let |two", "for &|One"].map(told), [None, None, None, None, None]);
    }
}
