/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the names of a text declare: an item, a member of one, a field or a variant, and where a definition of the index is in a text that
//! was edited.

use ridx_format::{raw_names, DefKind, ResolvedDefinition};
use ridx_syntax::{parse, NodeId, SyntaxKind as K, SyntaxTree, TokenKind as T};
use std::ops::Range;

/// The 1-based line of `text`, the one nearest to `line`, that declares now what the index has as `def`. `None` when the text has it no
/// more, or another name for it.
pub(super) fn line_of(text: &str, def: &ResolvedDefinition<'_>, line: u32) -> Option<u32> {
    let tree = parse(text);
    let places = raw_names::places(text, def.name.rsplit("::").next()?).filter_map(|place| {
        let found = declared_at(&tree, place.start).filter(|found| found.is(text, def))?;
        // An `impl` can stand in another module than its type, but of two for types of one name it is the one in the module of the type.
        let others = found.around.iter().filter(|name| raw_names::places(def.path, name).next().is_none()).count();
        Some((others, text[..place.start].matches('\n').count() as u32 + 1))
    });
    places.min_by_key(|&(others, at)| (others, at.abs_diff(line))).map(|(_, at)| at)
}

/// Whether the line of a definition of `kind` can be told by [`line_of`].
pub(super) fn is_told(kind: DefKind) -> bool {
    use DefKind::*;
    matches!(kind, Mod | Macro | Fn | Struct | StructCtor | Union | Enum | Variant | VariantCtor | Trait | TyAlias | Const | Static | Field | AssocFn | AssocTy | AssocConst)
}

/// What a name declares in a text.
#[derive(Debug, PartialEq)]
pub(crate) struct Declared<'t> {
    pub kind: DefKind,
    /// The names of what is around it in the file, and its own as the last. Only its own when it is in an `impl`.
    pub names: Vec<&'t str>,
    /// The names of the modules and functions around it, and those in front of the type that the `impl` is for. Its path can lack them.
    around: Vec<&'t str>,
    /// Where the `impl` that it is in names its type, and its trait.
    pub of_impl: Option<(Range<usize>, Option<Range<usize>>)>,
}

impl Declared<'_> {
    /// Whether it is what the index has as `def`, by the kind and by the names around it. `text` is the one that it is declared in.
    fn is(&self, text: &str, def: &ResolvedDefinition<'_>) -> bool {
        let kind = match def.kind {
            DefKind::StructCtor => DefKind::Struct,
            DefKind::VariantCtor => DefKind::Variant,
            kind => kind,
        };
        // `<shapes::Square as Area>::size`, `shapes::Square::size`.
        let has = |name: &Range<usize>| raw_names::places(def.path, raw_names::of_token(&text[name.clone()])).next().is_some();
        let is_around = match &self.of_impl {
            Some((ty, of_trait)) => has(ty) && of_trait.as_ref().map_or(!def.path.starts_with('<'), has),
            // One with `#[macro_export]` is at the root of the crate, wherever it stands.
            None if kind == DefKind::Macro => true,
            None => def.path.strip_suffix(self.names.join("::").as_str()).is_some_and(|before| before.is_empty() || before.ends_with("::")),
        };
        kind == self.kind && is_around
    }
}

/// What the name at the byte `at` of the text declares.
pub(crate) fn declared_at<'t>(tree: &SyntaxTree<'t>, at: usize) -> Option<Declared<'t>> {
    let name = raw_names::token_at(tree.src, at)?;
    let node = tree.covering(name.start);
    let chain: Vec<NodeId> = std::iter::once(node).chain(tree.ancestors(node)).collect();
    let item = chain.iter().position(|&node| tree.kind(node).is_item())?;
    let name_of = |node: NodeId| tree.child(node, K::Name).map(|name| raw_names::of_token(tree.text(name)));
    let (own, outer) = (chain[item], chain.get(item + 2).copied());
    let outer = outer.filter(|&outer| matches!(tree.kind(outer), K::Impl | K::Trait));
    // The items of a function are not in the module around it.
    let in_module = chain[item + 1..].iter().take_while(|&&around| tree.kind(around) != K::BlockExpr);
    let mut names: Vec<&str> = in_module.filter(|&&around| tree.kind(around) == K::Module || Some(around) == outer).filter_map(|&around| name_of(around)).collect();
    names.reverse();
    let mut around: Vec<&str> = chain[item + 1..].iter().filter(|&&around| matches!(tree.kind(around), K::Module | K::Fn)).filter_map(|&around| name_of(around)).collect();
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
        K::Module => DefKind::Mod,
        K::MacroRules => DefKind::Macro,
        _ => return None,
    };
    if let Some(outer) = outer.filter(|&outer| tree.kind(outer) == K::Impl) {
        let (ty, of_trait) = header_of(tree, outer)?;
        let path = tree.ancestors(tree.covering(ty.start)).find(|&node| tree.kind(node) == K::Path)?;
        let parts = tree.children(path).filter(|&part| tree.range(part).start < ty.start).flat_map(|part| tree.own_tokens(part));
        around.extend(parts.filter(|(_, token)| matches!(token.kind, T::Ident | T::RawIdent)).map(|(_, token)| raw_names::of_token(token.text(tree.src))));
        return Some(Declared { kind, names: vec![raw_names::of_token(&tree.src[name])], around, of_impl: Some((ty, of_trait)) });
    }
    names.push(raw_names::of_token(&tree.src[name]));
    Some(Declared { kind, names, around, of_impl: None })
}

/// Whether the name at the byte `at` of the text is where an item, a member of one, a field, a variant or a parameter is declared.
pub(crate) fn is_declared_at(tree: &SyntaxTree<'_>, at: usize) -> bool {
    let Some(name) = raw_names::token_at(tree.src, at) else { return false };
    let node = tree.covering(name.start);
    if tree.kind(node) == K::Name {
        let of = tree.parent(node).map(|of| tree.kind(of));
        return of.is_some_and(|of| {
            matches!(of, K::TypeParam | K::ConstParam | K::Module | K::MacroRules | K::Trait | K::TypeAlias | K::Const | K::Static | K::Fn | K::Struct | K::Enum | K::Union)
        });
    }
    // The fields of a struct and the variants of an enum are not parsed.
    let item = std::iter::once(node).chain(tree.ancestors(node)).find(|&node| tree.kind(node).is_item());
    item.is_some_and(|item| part_of(tree, item, name.start).is_some())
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
    let (mut depth, mut variant, mut before) = (0, None, None);
    for (number, token) in tokens.iter().enumerate() {
        let next = tokens.get(number + 1).map(|next| next.kind);
        // Behind the attributes and the `pub(…)` of it. Not `First` in `Second = First as isize`.
        let is_start = matches!(before.replace(token.kind), Some(T::LBrace | T::Comma | T::RBracket | T::Pub | T::RParen));
        if token.start as usize == at {
            return match (tree.kind(item), depth) {
                (K::Enum, 1) if is_start => Some((DefKind::Variant, None)),
                (K::Enum, 2) | (K::Struct | K::Union, 1) if is_start && next == Some(T::Colon) => Some((DefKind::Field, variant)),
                _ => None,
            };
        }
        match token.kind {
            T::LBrace | T::LParen | T::LBracket => depth += 1,
            T::RBrace | T::RParen | T::RBracket => depth -= 1,
            T::Ident | T::RawIdent if is_start && depth == 1 && tree.kind(item) == K::Enum => variant = Some(raw_names::of_token(token.text(tree.src))),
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
        let text = "mod inner {\n    pub struct One<T> { first: T, second: (u8, One<T>) }\n    impl<T> super::Tr for &One<T> {\n        type Out = u8;\n        fn get(&self) {}\n    }\n    impl One<u8> { const N: u8 = 1; }\n    enum Kind { Plain = One as isize, With { pub(crate) part: u8 }, Of(One<u8>) }\n}\ntrait Tr {\n    type Out;\n    const LEN: usize = 1;\n}\nstatic S: u8 = 1;\nfn run(one: u8) { let two = one; }\n";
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
            [told("|Plain ="), told("|Of("), told("|part")],
            [is(DefKind::Variant, "inner::Kind::Plain"), is(DefKind::Variant, "inner::Kind::Of"), is(DefKind::Field, "inner::Kind::With::part")]
        );
        assert_eq!([told("const |LEN"), told("static |S"), told("fn |run")], [is(DefKind::AssocConst, "Tr::LEN"), is(DefKind::Static, "S"), is(DefKind::Fn, "run")]);
        // Types that are only named, parameters and variables.
        assert_eq!(["first: |T", "Of(|One", "run(|one", "let |two", "for &|One", "= |One as"].map(told), [const { None }; 6]);
        let is_declared = |mark: &str| is_declared_at(&tree, text.find(&mark.replace('|', "")).unwrap() + mark.find('|').unwrap());
        assert_eq!(["mod |inner", "One<|T>", "|first: T", "impl<|T>", "|Of(", "|part", "type |Out;", "fn |run"].map(is_declared), [true; 8]);
        assert_eq!(["first: |T", "Of(|One", "run(|one", "let |two", "for &|One", "= |One as", "super::|Tr"].map(is_declared), [false; 7]);
    }
    #[test]
    fn a_definition_is_found_where_the_text_has_it_now() {
        let text = "mod a {\n    impl One {\n        fn new(size: u8) {}\n    }\n    impl Two {\n        fn new() {}\n    }\n    impl Tr for &Two {\n        fn new() {}\n    }\n}\nmod b { struct One; impl One { fn new() {} } }\npub enum Two { One(u8), Two { one: u8 } }\nfn run() {\n    struct Two;\n}\nfn other() { struct Two; }\nimpl c::Four { fn new() {} }\nimpl d :: Four { fn new() {} }\n";
        let line = |kind: DefKind, path: &str, near: u32| {
            let name = path.rsplit("::").next().unwrap();
            let (signature, source_root, unit_key, reader_idx) = (None, None, None, None);
            let (start_line, start_col, end_line, end_col, is_macro_expansion, is_reexport) = (1, 1, 1, 1, false, false);
            let def = ResolvedDefinition {
                name,
                path,
                kind,
                signature,
                file: "lib.rs",
                start_line,
                start_col,
                end_line,
                end_col,
                is_macro_expansion,
                is_reexport,
                source_root,
                unit_key,
                reader_idx,
            };
            line_of(text, &def, near)
        };
        let member = DefKind::AssocFn;
        // By the type and the trait that it belongs to, however near another one of its name is.
        assert_eq!([line(member, "a::One::new", 6), line(member, "a::Two::new", 3), line(member, "<&a::Two as Tr>::new", 1)], [Some(3), Some(6), Some(9)]);
        assert_eq!([line(member, "a::Three::new", 6), line(member, "<a::Two as Other>::new", 9), line(DefKind::Fn, "a::new", 3)], [None; 3]);
        assert_eq!([line(member, "a::One::new", 12), line(member, "b::One::new", 1)], [Some(3), Some(12)]);
        assert_eq!([line(DefKind::Enum, "Two", 15), line(DefKind::Struct, "run::Two", 17), line(DefKind::Struct, "other::Two", 1)], [Some(13), Some(15), Some(17)]);
        assert_eq!([line(member, "c::Four::new", 19), line(member, "d::Four::new", 1)], [Some(18), Some(19)]);
        assert_eq!([line(DefKind::VariantCtor, "Two::One", 1), line(DefKind::Field, "Two::Two::one", 1), line(DefKind::Mod, "a", 9)], [Some(13), Some(13), Some(1)]);
    }
}
