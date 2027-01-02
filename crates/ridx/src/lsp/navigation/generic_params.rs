/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The places of a type parameter, a const parameter, a lifetime, or the label of a loop. All of them are in the item, the bound or the loop
//! that declares it, and the text tells which these are.

pub(super) mod in_strings;

use super::syntactic::token_index;
use crate::lsp::editing::shorthand::Shorthands;
use crate::overlay::macro_args::{is_label, MacroArgs};
use ridx_format::raw_names::of_token;
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, TokenKind as T};
use std::ops::Range;

/// The bytes of all places of such a name, in their order, and those where it is declared.
#[derive(Debug, PartialEq)]
pub(in crate::lsp) struct Places {
    pub all: Vec<Range<usize>>,
    pub declared: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Type,
    Const,
    Lifetime,
    Label,
}

/// Where a name is known, with what it is there.
#[derive(Clone, Debug, PartialEq)]
struct Scope {
    node: NodeId,
    kind: Kind,
    declared: Range<usize>,
}

/// A text with what is asked of its tokens.
struct Text<'t, 's> {
    tree: &'t SyntaxTree<'s>,
}

impl Text<'_, '_> {
    fn name(&self, token: usize) -> &str {
        of_token(self.tree.tokens[token].text(self.tree.src))
    }

    /// The kinds of the tokens before the one with this number, from it on, without spaces and comments.
    fn before(&self, token: usize) -> impl Iterator<Item = T> + '_ {
        self.tree.tokens[..token].iter().rev().filter(|token| !token.is_trivia()).map(|token| token.kind)
    }

    fn behind(&self, token: usize) -> impl Iterator<Item = T> + '_ {
        self.tree.tokens[token + 1..].iter().filter(|token| !token.is_trivia()).map(|token| token.kind)
    }

    fn up(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::once(node).chain(self.tree.ancestors(node))
    }

    /// The parameter `name` of the list `list`: its kind, and the bytes of its name.
    fn declared_in(&self, list: NodeId, name: &str) -> Option<(Kind, Range<usize>)> {
        self.tree.children(list).find_map(|parameter| {
            let (kind, named) = match self.tree.kind(parameter) {
                K::LifetimeParam => (Kind::Lifetime, K::Lifetime),
                K::TypeParam => (Kind::Type, K::Name),
                K::ConstParam => (Kind::Const, K::Name),
                _ => return None,
            };
            let place = self.tree.range(self.tree.child(parameter, named)?);
            (of_token(&self.tree.src[place.clone()]) == name).then_some((kind, place))
        })
    }

    /// The innermost item or bound around `node` that has a parameter `name`. An item in the body of a function knows none from outside.
    fn scope_of(&self, node: NodeId, name: &str) -> Option<Scope> {
        // What `for<'a>` stands in front of has the parameter, too.
        for node in self.up(node).filter(|&node| self.tree.kind(node) != K::ForBinder) {
            let binder = self.tree.child(node, K::ForBinder).and_then(|binder| self.tree.child(binder, K::GenericParamList));
            let lists = [self.tree.child(node, K::GenericParamList), binder];
            if let Some((kind, declared)) = lists.into_iter().flatten().find_map(|list| self.declared_in(list, name)) {
                return Some(Scope { node, kind, declared });
            }
            let is_item =
                matches!(self.tree.kind(node), K::Fn | K::Impl | K::Trait | K::Struct | K::Enum | K::Union | K::TypeAlias | K::Const | K::Static | K::Module | K::MacroRules);
            if is_item && self.tree.parent(node).is_none_or(|above| self.tree.kind(above) != K::ItemList) {
                return None;
            }
        }
        None
    }

    /// The loop or block around `node` that has the label `name`.
    fn labelled(&self, node: NodeId, name: &str) -> Option<Scope> {
        let around = self.up(node).take_while(|&node| !matches!(self.tree.kind(node), K::Fn | K::ClosureExpr));
        around.into_iter().find_map(|node| {
            let label = self.tree.tokens_of(self.tree.child(node, K::Label)?).iter().find(|token| token.kind == T::Lifetime)?;
            (label.text(self.tree.src) == name).then(|| Scope { node, kind: Kind::Label, declared: label.range() })
        })
    }

    /// Whether the lifetime token is a label: `'a: loop`, `break 'a`.
    fn is_label(&self, token: usize) -> bool {
        let mut behind = self.behind(token);
        matches!(self.before(token).next(), Some(T::Break | T::Continue))
            || behind.next() == Some(T::Colon) && matches!(behind.next(), Some(T::Loop | T::While | T::For | T::LBrace)) && self.before(token).next() != Some(T::Lt)
    }

    /// Whether the name can be that of a parameter of this kind, where it stands.
    fn can_be(&self, token: usize, node: NodeId, kind: Kind) -> bool {
        let is = |found: Option<T>, kind: T| found == Some(kind);
        let mut before = self.before(token);
        let (first, second) = (before.next(), before.next());
        // Behind a dot or a path, and not in `0..N`.
        if (is(first, T::Dot) && !is(second, T::Dot)) || (is(first, T::Colon) && is(second, T::Colon)) {
            return false;
        }
        match self.tree.kind(node) {
            K::Name => self.tree.parent(node).is_some_and(|parameter| matches!(self.tree.kind(parameter), K::TypeParam | K::ConstParam)),
            // What a constant is when it is not given: `const M: usize = N`.
            K::ConstParam => kind == Kind::Const,
            K::PathSegment => {
                let path = self.tree.parent(node);
                let is_alone = path.is_some_and(|path| self.tree.children(path).filter(|&segment| self.tree.kind(segment) == K::PathSegment).count() == 1);
                let of = path.and_then(|path| self.tree.parent(path)).map(|of| self.tree.kind(of));
                // A type is no value, and can have a variant or a constant of its name beside it. A constant is no type, but stands where one
                // does between the brackets of `Of<N>`.
                let is_value = matches!(of, Some(K::PathExpr | K::PathPat | K::TupleStructPat | K::RecordExpr | K::RecordPat));
                let argument = path.and_then(|path| self.tree.parent(path)).and_then(|of| self.tree.parent(of));
                let is_type = of != Some(K::PathExpr) && !argument.is_some_and(|argument| self.tree.kind(argument) == K::TypeArg);
                let is_other = is_alone && if kind == Kind::Type { is_value } else { is_type };
                !is_other && of != Some(K::MacroCall)
            }
            K::TokenTree => {
                let mut behind = self.behind(token);
                let (next, other) = (behind.next(), behind.next());
                let is_named = is(next, T::Colon) && !is(other, T::Colon);
                match self.tree.parent(node).map(|of| self.tree.kind(of)) {
                    // Those of an enum are its variants, with what they hold.
                    Some(K::Enum) => !is_named && !(self.depth_in(token, node) == 1 && matches!(first, Some(T::LBrace | T::Comma | T::RBracket))),
                    Some(K::Struct | K::Union) => !is_named,
                    _ => !is(next, T::Bang),
                }
            }
            _ => false,
        }
    }

    /// How many brackets of the node `tree` are open around the token.
    fn depth_in(&self, token: usize, tree: NodeId) -> i32 {
        let depth = |kind: T| i32::from(matches!(kind, T::LBrace | T::LParen | T::LBracket)) - i32::from(matches!(kind, T::RBrace | T::RParen | T::RBracket));
        self.tree.tokens[self.tree.node(tree).first as usize..token].iter().map(|token| depth(token.kind)).sum()
    }

    /// Where the name that the token is, or is a use of, is known.
    fn scope(&self, token: usize) -> Option<Scope> {
        let (kind, start) = (self.tree.tokens[token].kind, self.tree.tokens[token].start as usize);
        let (node, name) = (self.tree.covering(start), self.name(token));
        match kind {
            T::Lifetime if self.is_label(token) => self.labelled(node, name),
            T::Lifetime => self.scope_of(node, name),
            T::Ident | T::RawIdent => self.scope_of(node, name).filter(|scope| self.can_be(token, node, scope.kind)),
            _ => None,
        }
    }
}

/// The lifetime or the label at byte `at` of `text`, in the string of an attribute too.
pub(in crate::lsp) fn lifetime_at(text: &str, at: usize) -> Option<Range<usize>> {
    let tree = ridx_syntax::parse(text);
    let token = tree.tokens[token_index(&tree, at)?];
    match token.kind {
        T::Lifetime => Some(token.range()),
        T::Str | T::RawStr => Text { tree: &tree }.named_in_string(at).filter(|(scope, _)| scope.kind == Kind::Lifetime).map(|(_, place)| place),
        _ => None,
    }
}

/// The places of the parameter, the lifetime or the label that byte `at` of `text` names.
pub(in crate::lsp) fn places(text: &str, at: usize) -> Option<Places> {
    places_in_tree(&ridx_syntax::parse(text), at)
}

/// The same for a text that is parsed already.
pub(super) fn places_in_tree(tree: &SyntaxTree<'_>, at: usize) -> Option<Places> {
    let (text, of) = (tree.src, Text { tree });
    let token = token_index(tree, at)?;
    // A const parameter can stand in a format string.
    let macros = std::cell::OnceCell::new();
    let in_strings = || macros.get_or_init(|| MacroArgs::of(text)).in_strings().filter(|argument| argument.is_use).map(|argument| argument.name.clone());
    let captured = |name: &Range<usize>| of.scope_of(tree.covering(name.start), &text[name.clone()]).filter(|scope| scope.kind == Kind::Const);
    let (scope, name) = match tree.tokens[token].kind {
        T::Str | T::RawStr => {
            let captured = || in_strings().find(|name| (name.start..=name.end).contains(&at)).and_then(|name| Some((captured(&name)?, name)));
            let (scope, name) = captured().or_else(|| of.named_in_string(at))?;
            (scope, of_token(&text[name]))
        }
        _ => (of.scope(token)?, of.name(token)),
    };
    let node = tree.node(scope.node);
    let fields = std::cell::OnceCell::new();
    let is_field = |name: &Range<usize>| is_label(&text[name.end..]) && fields.get_or_init(|| Shorthands::of_tree(tree)).struct_in_macro(name.start).is_some();
    let is_other = |token: usize| {
        let name = tree.tokens[token].range();
        macros.get_or_init(|| MacroArgs::of(text)).at(&name).is_some_and(|argument| !argument.is_use) || is_field(&name)
    };
    let is_it = |&token: &usize| {
        let is_name = matches!(tree.tokens[token].kind, T::Lifetime | T::Ident | T::RawIdent) && of.name(token) == name;
        is_name && of.scope(token).as_ref() == Some(&scope) && !is_other(token)
    };
    let mut all: Vec<Range<usize>> = (node.first as usize..node.end as usize).filter(is_it).map(|token| tree.tokens[token].range()).collect();
    if scope.kind == Kind::Const {
        all.extend(in_strings().filter(|place| text[place.clone()] == *name && captured(place).as_ref() == Some(&scope)));
    }
    all.extend(of.in_strings((scope.node, scope.kind), name));
    all.sort_by_key(|place| place.start);
    Some(Places { all, declared: scope.declared })
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    /// `text` with `«»` around the places of the name at the first of them, asked at each.
    fn check(marked: &str) {
        let text = marked.replace(['«', '»'], "");
        let mut places: Vec<Range<usize>> = Vec::new();
        let mut at = 0;
        for (number, part) in marked.split(['«', '»']).enumerate() {
            if number % 2 == 1 {
                places.push(at..at + part.len());
            }
            at += part.len();
        }
        for place in &places {
            for at in [place.start, place.end - 1] {
                let found = super::places(&text, at).unwrap_or_else(|| panic!("nothing at {at} of {text}"));
                assert_eq!(found.all, places, "{at} of {text}");
                assert!(places.contains(&found.declared), "{text}");
            }
        }
    }

    #[test]
    fn a_parameter_in_its_item() {
        for text in [
            "impl<«K», V> Pair<«K», V> { fn key(&self) -> &«K» { &self.key } }\nimpl<K: Clone, V> Pair<K, V> { fn copied(&self) -> K { K::default() } }",
            "fn f<«T»: Into<u8>>(t: «T») -> Vec<«T»> where «T»: Copy { let x: «T» = «T»::made::<«T»>(t.T, m::T, Self::T); vec![«T»::new(), t.T, T!()] }",
            // An item inside of the body has names of its own.
            "fn f<«T»>(t: «T») { fn g<T>(t: T) {} struct S(T); let c = |x: «T»| x; }",
            "impl<«T»> S<«T»> { fn f<U>(self, u: U) -> «T» { const A: T = 1; } const B: «T» = 1; }",
            // A variant and a constant can have the name of a type.
            "enum Either<«A», B> { A(«A»), #[a] B(B), C { a: «A» } }",
            "fn f<«A»>(a: «A») -> E<«A»> { match a { A => E::A, A(x) => A(x) } }",
            "struct S<«T», U> { t: «T», u: fn(«T») -> U }",
            "struct S<«T»>(pub «T», Vec<«T»>) where «T»: Copy;",
            "#[derive_where(Clone; «T»)]\nstruct S<«T»>(«T»);",
            "trait Tr<«T» = u8>: Other<«T»> { type Item: Into<«T»>; fn m(&self, t: «T»); }",
            "fn f<«r#type»>(a: «r#type») {}",
            // The attributes have it in strings.
            "#[a(b = \"T of {«T»} {«T»:?}\")]\nstruct S<«T»> { #[c(\"{«T»}, {T2}\")] t: «T», #[doc = \"{T}\"] u: u8 }",
            "/// {T}\n#[doc = \"{T}\"]\n#[a(\"{«T»}\")]\nfn f<«T»>(t: «T») { g(\"{T}\") }",
            "fn f() { #[a]\n#[b(\"{«T»}\")] enum E<«T»> { A(#[b(\"{«T»}\")] «T») } #[b(\"{T}\")] struct S; }",
            "fn f<«T»>(_: [u8; { 1 }], #[a(\"{«T»}\")] t: «T») {}",
            "#[a(\"{«T»}\")] impl<«T»> S<«T»> { #[a(\"{«T»}\")] fn f(&self) { #[b(\"{T}\")] struct A; } #[a(\"{T}\")] fn g<T>(t: T) {} }",
            "#[a(\"{«r#kind»}\")] struct S<«r#kind»>(«r#kind»);",
            // A const parameter is a value, and stands in strings too.
            "fn f<const «N»: usize>(a: [u8; «N»]) -> [u8; «N»] { println!(\"{«N»} {:«N»$} N {{N}}\", 1); let b = «N» + 1; [0; «N»] }",
            "fn f<const «N»: usize>() { println!(\"{N}\", N = 1); g::<«N»>(); g::<{ «N» + 1 }>() }",
            "fn f<const «N»: usize>() { for i in 0..«N» { a[..=«N»]; m!(..«N», a.N) } }",
            "fn f<const «N»: usize>(a: Of<«N»>, b: &N) -> [N; «N»] { let _: N; let _: Vec<Of<«N»>>; m!(«N») }",
            "struct Of<const «N»: usize, const M: usize = «N», const L: usize = { «N» + 1 }>([u8; «N»]);",
            // A field of its name in a macro call.
            "fn f<const «N»: usize>() { vec![Of { N: «N», of: [«N»; 2] }]; m!(«N»: usize, «N») }",
        ] {
            check(text);
        }
    }

    #[test]
    fn a_lifetime_and_a_label() {
        for text in [
            "impl<«'a»> View<«'a»> { fn text(&self) -> &«'a» str { self.text } fn other<'b>(&'b self) where «'a»: 'b {} }\nfn f<'a>(a: &'a u8) {}",
            "struct S<«'a», T: «'a»> { a: &«'a» T }",
            "#[cfg_attr(all(), doc = \"'a\")]\n#[a(b = \"«'a» + 'ab\")]\nstruct S<«'a», 'ab> { #[a(\"T: «'a», 'a'\")] a: &«'a» &'ab u8 }",
            "fn f<'a>(g: &dyn for<«'b»> Fn(&«'b» u8) -> &«'b» u8, a: &'a u8) where for<'b> u8: Tr<'b> {}",
            "fn f<«'a»>(a: &«'a» u8) { 'a: loop { break 'a; } let c = for<'a> |x: &'a u8| {}; g::<«'a»>(a); m!(&«'a» u8) }",
            "fn f<'a>(a: &'a u8) { «'a»: loop { while x { continue «'a»; } if y { break «'a» 1; } 'a: for a in b { break 'a; } } }",
            "trait T { type Item<«'c»>: Tr<«'c»> where Self: «'c»; fn f<'c>(c: &'c u8); }",
        ] {
            check(text);
        }
    }

    #[test]
    fn other_names() {
        for text in ["fn f<T>(t: T) { |t; }", "fn f(a: &|'static u8) {}", "fn f(a: &|'_ u8) {}", "fn f() { let T = 1; |T }", "struct |S<T>(T);", "", "fn f<T>() { \"|T\" }"] {
            let at = text.find('|').unwrap_or_default();
            assert_eq!(super::places(&text.replace('|', ""), at), None, "{text}");
        }
    }
}
