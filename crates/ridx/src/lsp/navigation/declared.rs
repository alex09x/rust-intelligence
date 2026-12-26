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
use ridx_syntax::name_res::parts_with_attributes;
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
    let kind = if is_own_name {
        kind_of(tree.kind(own), outer.is_some())?
    } else {
        names.push(name_of(own)?);
        let part = parts_of(tree, own).into_iter().find(|part| part.name.start == name.start)?;
        names.extend(part.variant.and_then(|variant| Some(raw_names::of_token(&tree.src[raw_names::token_at(tree.src, variant)?]))));
        part.kind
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

/// What an item is, one of an `impl` or a trait when `is_member`.
fn kind_of(item: K, is_member: bool) -> Option<DefKind> {
    Some(match item {
        K::Fn if is_member => DefKind::AssocFn,
        K::TypeAlias if is_member => DefKind::AssocTy,
        K::Const if is_member => DefKind::AssocConst,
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
    })
}

/// What the name at the byte `at` of the text declares, a part of a type left out.
pub(crate) fn kind_at(tree: &SyntaxTree<'_>, at: usize) -> Option<DefKind> {
    let item = item_at(tree, at)?;
    match tree.kind(item) {
        K::TypeParam => Some(DefKind::TyParam),
        K::ConstParam => Some(DefKind::ConstParam),
        kind => kind_of(kind, outer_of(tree, item).is_some()),
    }
}

/// The item whose name is at the byte `at`.
fn item_at(tree: &SyntaxTree<'_>, at: usize) -> Option<NodeId> {
    let name = tree.covering(raw_names::token_at(tree.src, at)?.start);
    tree.parent(name).filter(|_| tree.kind(name) == K::Name)
}

/// The `impl` or the trait that `item` is in.
fn outer_of(tree: &SyntaxTree<'_>, item: NodeId) -> Option<NodeId> {
    tree.parent(item).and_then(|list| tree.parent(list)).filter(|&outer| matches!(tree.kind(outer), K::Impl | K::Trait))
}

/// The trait that the item whose name is at the byte `at` is of, by the byte that a name of the trait starts at: the own name of the trait that
/// has the item, or the one that the `impl` around it gives in its header.
pub(crate) enum OfTrait {
    Declared(usize),
    Implements(usize),
}

pub(crate) fn trait_of(tree: &SyntaxTree<'_>, at: usize) -> Option<OfTrait> {
    let outer = outer_of(tree, item_at(tree, at)?)?;
    if tree.kind(outer) == K::Trait {
        return tree.child(outer, K::Name).map(|own| OfTrait::Declared(tree.range(own).start));
    }
    tree.own_tokens(outer).find(|(_, token)| token.kind == T::For)?;
    let of = tree.children(outer).find(|&part| tree.kind(part).is_type())?;
    let path = std::iter::once(of).chain(tree.descendants(of)).find(|&part| tree.kind(part) == K::Path)?;
    let last = tree.children(path).filter(|&part| tree.kind(part) == K::PathSegment).last()?;
    Some(OfTrait::Implements(tree.range(last).start))
}

/// Where the trait whose name starts at the byte `of` declares its item `name`, one of `kind`.
pub(crate) fn item_of_trait(tree: &SyntaxTree<'_>, of: usize, item: (DefKind, &str)) -> Option<usize> {
    item_in(tree, item_at(tree, of).filter(|&item| tree.kind(item) == K::Trait)?, item).map(|own| own.start)
}

/// The name of the item `name`, one of `kind`, in the `impl` or the trait `node`.
pub(crate) fn item_in(tree: &SyntaxTree<'_>, node: NodeId, (kind, name): (DefKind, &str)) -> Option<Range<usize>> {
    let list = tree.child(node, K::ItemList)?;
    let names = tree.children(list).filter(|&item| kind_of(tree.kind(item), true) == Some(kind)).filter_map(|item| tree.child(item, K::Name));
    names.map(|own| tree.range(own)).find(|own| raw_names::is_token_of(&tree.src[own.clone()], name))
}

/// Whether the module whose name is at the byte `at` is in a file of its own: `mod name;`.
pub(crate) fn is_module_of_file(tree: &SyntaxTree<'_>, at: usize) -> bool {
    item_at(tree, at).is_some_and(|item| tree.kind(item) == K::Module && tree.child(item, K::ItemList).is_none())
}

/// Whether the name at the byte `at` of the text is where an item, a member of one, a field, a variant or a parameter is declared.
pub(crate) fn is_declared_at(tree: &SyntaxTree<'_>, at: usize) -> bool {
    let Some(name) = raw_names::token_at(tree.src, at) else { return false };
    kind_at(tree, name.start).is_some() || part_at(tree, name.start).is_some()
}

/// The last name of the first path in the type `ty`.
fn name_in(tree: &SyntaxTree<'_>, ty: NodeId) -> Option<Range<usize>> {
    let path = std::iter::once(ty).chain(tree.descendants(ty)).find(|&part| tree.kind(part) == K::Path)?;
    let last = tree.children(path).filter(|&part| tree.kind(part) == K::PathSegment).last()?;
    let name = tree.own_tokens(last).find(|(_, token)| matches!(token.kind, T::Ident | T::RawIdent))?.1;
    Some(name.start as usize..name.end as usize)
}

/// Where the header of the `impl` names the trait.
pub(crate) fn trait_in_header(tree: &SyntaxTree<'_>, node: NodeId) -> Option<Range<usize>> {
    tree.own_tokens(node).find(|(_, token)| token.kind == T::For)?;
    name_in(tree, tree.children(node).find(|&part| tree.kind(part).is_type())?)
}

/// Where the header of the `impl` names the type that it is for, and the trait. `None` when that is no named type, as in `impl Tr for ()`.
pub(crate) fn header_of(tree: &SyntaxTree<'_>, node: NodeId) -> Option<(Range<usize>, Option<Range<usize>>)> {
    let ty = tree.children(node).filter(|&part| tree.kind(part).is_type()).last()?;
    Some((name_in(tree, ty)?, trait_in_header(tree, node)))
}

/// A field or a variant, where a type declares it.
struct Part {
    kind: DefKind,
    name: Range<usize>,
    /// Where the name of the variant starts that a field is in.
    variant: Option<usize>,
}

/// Whether a `<` behind such a token starts the arguments of a path or `<T as Tr>`, and compares nothing.
fn is_before_type(kind: T) -> bool {
    !kind.is_literal() && !matches!(kind, T::Ident | T::RawIdent | T::SelfType | T::RParen | T::RBracket | T::RBrace | T::Lt | T::Gt | T::True | T::False)
}

/// The fields and variants of the type `item`. They are not parsed.
fn parts_of(tree: &SyntaxTree<'_>, item: NodeId) -> Vec<Part> {
    let tokens = tree.child(item, K::TokenTree).map_or(&[][..], |body| tree.tokens_of(body));
    let tokens: Vec<_> = tokens.iter().filter(|token| !token.is_trivia()).collect();
    // `size: u8`, and not `std::io::Error`.
    let has_type = |number: usize| {
        let colon = tokens.get(number + 1).filter(|token| token.kind == T::Colon);
        colon.is_some_and(|colon| tokens.get(number + 2).is_none_or(|next| next.kind != T::Colon || next.start != colon.end))
    };
    // `open`: how many `<` are, in the braces of the type and in those of a variant.
    let (mut depth, mut open, mut variant, mut before, mut found) = (0_usize, [0_usize; 3], None, None, Vec::new());
    for (number, token) in tokens.iter().enumerate() {
        let (last, angles) = (before, open.get(depth).copied());
        // Behind the attributes and the `pub(…)` of it. Not `First` in `Second = First as isize`, nor `u8` in `Second = size_of::<Pair<u16, u8>>() as isize`.
        let is_start = matches!(before.replace(token.kind), Some(T::LBrace | T::Comma | T::RBracket | T::Pub | T::RParen)) && angles == Some(0);
        let name = token.start as usize..token.end as usize;
        match token.kind {
            // Of a type, or in the value of a variant, where `A < 3` and `1 << 3` are something else.
            T::Lt if depth != 1 || tree.kind(item) != K::Enum || angles > Some(0) || last.is_some_and(is_before_type) => {
                open.iter_mut().skip(depth).take(1).for_each(|open| *open += 1)
            }
            // Not the arrow of `fn() -> u8`.
            T::Gt if last != Some(T::Minus) => open.iter_mut().skip(depth).take(1).for_each(|open| *open = open.saturating_sub(1)),
            T::LBrace | T::LParen | T::LBracket => {
                depth += 1;
                open.iter_mut().skip(depth).for_each(|open| *open = 0);
            }
            T::RBrace | T::RParen | T::RBracket => depth = depth.saturating_sub(1),
            T::Ident | T::RawIdent if is_start => match (tree.kind(item), depth) {
                (K::Enum, 1) => {
                    variant = Some(name.start);
                    found.push(Part { kind: DefKind::Variant, name, variant: None });
                }
                (K::Enum, 2) | (K::Struct | K::Union, 1) if has_type(number) => found.push(Part { kind: DefKind::Field, name, variant }),
                _ => {}
            },
            _ => {}
        }
    }
    found
}

/// The names of the variants of `item`, an enum.
pub(crate) fn variants_of(tree: &SyntaxTree<'_>, item: NodeId) -> impl Iterator<Item = Range<usize>> {
    parts_of(tree, item).into_iter().filter(|part| part.kind == DefKind::Variant).map(|part| part.name)
}

/// The fields and variants of the type `item` that are there under a condition, or in a variant that is: the name of the variant that a field is in, and
/// the bytes of its own.
pub(crate) fn conditional_parts<'s>(tree: &SyntaxTree<'s>, item: NodeId) -> Vec<(&'s str, Range<usize>)> {
    let conditional: Vec<usize> = parts_with_attributes(tree, item).iter().filter(|part| part.has_cfg(tree.src)).map(|part| part.name()).collect();
    if conditional.is_empty() {
        return Vec::new();
    }
    let named = |at: usize| raw_names::token_at(tree.src, at).map_or("", |name| raw_names::of_token(&tree.src[name]));
    let parts = parts_of(tree, item).into_iter().filter(|part| [Some(part.name.start), part.variant].into_iter().flatten().any(|at| conditional.contains(&at)));
    parts.map(|part| (part.variant.map_or("", named), part.name)).collect()
}

/// The type around the byte `at`.
fn type_around(tree: &SyntaxTree<'_>, at: usize) -> Option<NodeId> {
    let node = tree.covering(at);
    let item = std::iter::once(node).chain(tree.ancestors(node)).find(|&node| tree.kind(node).is_item());
    item.filter(|&item| matches!(tree.kind(item), K::Struct | K::Enum | K::Union))
}

/// The field or the variant whose name starts at the byte `at` where a type declares it, and the byte that the name of what it is in starts at:
/// of the struct, of the variant or of the enum.
pub(crate) fn part_at(tree: &SyntaxTree<'_>, at: usize) -> Option<(DefKind, usize)> {
    let item = type_around(tree, at)?;
    let part = parts_of(tree, item).into_iter().find(|part| part.name.start == at)?;
    let own = || Some(tree.range(tree.child(item, K::Name)?).start);
    Some((part.kind, part.variant.or_else(own)?))
}

/// Where the field `name` is declared of the struct or the variant whose own name starts at the byte `of`.
pub(crate) fn field_of(tree: &SyntaxTree<'_>, of: usize, name: &str) -> Option<Range<usize>> {
    let item = type_around(tree, of)?;
    let is_own = tree.child(item, K::Name).is_some_and(|own| tree.range(own).start == of);
    let is_it = |part: &Part| part.kind == DefKind::Field && part.variant == (!is_own).then_some(of) && raw_names::is_token_of(&tree.src[part.name.clone()], name);
    parts_of(tree, item).into_iter().find(is_it).map(|part| part.name)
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
        let at = |mark: &str| text.find(&mark.replace('|', "")).unwrap() + mark.find('|').unwrap();
        let parts = ["|first: T", "|Of(", "|part"].map(|mark| part_at(&tree, at(mark)));
        assert_eq!(parts, [Some((DefKind::Field, at("struct |One"))), Some((DefKind::Variant, at("enum |Kind"))), Some((DefKind::Field, at("|With {")))]);
        let fields =
            [("struct |One", "second"), ("|With {", "part"), ("enum |Kind", "part"), ("|Of(", "part")].map(|(of, name)| field_of(&tree, at(of), name).map(|name| name.start));
        assert_eq!(fields, [Some(at("|second:")), Some(at("|part")), None, None]);
    }

    #[test]
    fn a_type_in_the_value_of_a_variant_is_no_variant() {
        let text = "enum Size {\n    A = size_of::<Result<u8, u16>>() as isize,\n    Less = if 1 < 2 { 1 } else { 0 },\n    Of = <u8 as Tr<u8, i8>>::N + of::<<u8 as Tr<u8, u16>>::Out, i8>() - <u8>::MIN,\n    B = 1 << 3,\n    #[cfg(any())]\n    C = of::<fn(u8) -> u8, { 1 < 2 }, D>(8 >> 1),\n    E(Vec<u8>),\n    F = 9 >> 1,\n    G,\n}\n";
        let tree = parse(text);
        let item = tree.descendants(tree.root()).find(|&node| tree.kind(node) == K::Enum).unwrap();
        assert_eq!(variants_of(&tree, item).map(|name| &text[name]).collect::<Vec<_>>(), ["A", "Less", "Of", "B", "C", "E", "F", "G"]);
    }

    #[test]
    fn a_type_of_a_field_is_no_field() {
        let text = "struct One { a: Result<u8, std::io::Error>, b: Box<dyn Fn(u8, u8) -> Vec<u8, core::A>>, c: [u8; { 1 < 2 } as usize], d: ::d::D }\nenum Two { A { a: Result<u8, std::io::Error>, b: u8 }, B(u8, std::io::Error), C { c: <u8 as Tr<u8, e::F>>::Out, d: u8 } }\n";
        let tree = parse(text);
        let types = tree.children(tree.root()).filter(|&node| matches!(tree.kind(node), K::Struct | K::Enum));
        let fields = types.map(|item| parts_of(&tree, item).into_iter().filter(|part| part.kind == DefKind::Field).map(|part| &text[part.name]).collect::<String>());
        assert_eq!(fields.collect::<Vec<_>>(), ["abcd", "abcd"]);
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
