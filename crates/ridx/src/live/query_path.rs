/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a path goes on with behind `::`: the variants and members of a type, those of a trait, what a type parameter has by its bounds, and
//! the items of a module. What the path stands for is told by the name resolution, in the text as it is now.

use std::path::PathBuf;

use ridx_format::WorkspaceIndex;
use ridx_syntax::name_res::{ExtScopeCache, FileId, FileNameRes, ImplTargetKey, ItemKind as IK, ModuleId, PrimTy, ResTarget};
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, Token, TokenKind as T};

use super::parsed::CachedParsed;
use super::path_members::{number_of, Members};
use super::query_scope::ScopeName;
use super::query_state::LiveEngine;
use super::v5_db::RidxV5ItemDb;

/// A name that a path goes on with: a variant, a member of a type or a trait, an item of a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathName {
    pub name: ScopeName,
    /// The trait that a type has it by.
    pub of_trait: Option<String>,
    /// How it is declared, when that is in text the index has not compiled.
    pub written: Option<String>,
}

/// What is known about a place behind a path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BehindPath {
    /// The names that can follow, as far as they are known.
    pub names: Vec<PathName>,
    /// Whether these are all. They are not when it is not known what the path stands for, or when that is a module of another crate, of which
    /// the index knows everything.
    pub is_complete: bool,
    /// Whether a type stands there, or else a value or a pattern. `None` where the text does not tell, as in the call of a macro.
    pub is_type: Option<bool>,
}

/// What stands before the `::` of a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Before {
    /// The last name of a path starts at this byte: `Vec` in `Vec::<u8>::`, `Of` in `<T as Of<u8>>::`.
    Name(u32),
    /// The same behind `dyn`: `Any` in `<dyn Any + Send>::`.
    Object(u32),
    /// A type without a name of its own: `<[u8]>::`.
    Head(ImplTargetKey),
}

/// What can follow the `::` before byte `at` of the file read last.
pub(super) fn query_names_behind(ws: &WorkspaceIndex, engine: &mut LiveEngine, unit: &(usize, FileId, PathBuf), at: u32) -> BehindPath {
    let Some(parsed) = engine.parsed.clone() else { return BehindPath::default() };
    let (st, mut found) = (parsed.tree(), None);
    while let Some(before) = before_colons(st, at) {
        let mut cache = std::mem::take(&mut engine.shared_ext_cache);
        found = names_behind(ws, engine, unit, (&parsed, before, at), &mut cache);
        engine.shared_ext_cache = cache;
        if !engine.read_asked(ws) {
            break;
        }
    }
    let (names, is_known) = found.unwrap_or_default();
    // Only an index that lacks something has nothing for a crate without edits.
    let is_complete = is_known && (!names.is_empty() || engine.dirty_crates.contains_key(&unit.0));
    let here = st.covering(at.saturating_sub(1) as usize);
    let is_type = std::iter::once(here).chain(st.ancestors(here)).find_map(|node| stands_for_type(st, node)).flatten();
    BehindPath { names, is_complete, is_type }
}

fn names_behind(
    ws: &WorkspaceIndex,
    engine: &LiveEngine,
    unit: &(usize, FileId, PathBuf),
    (parsed, before, at): (&CachedParsed, Before, u32),
    cache: &mut ExtScopeCache,
) -> Option<(Vec<PathName>, bool)> {
    let now = engine.active_def_map(unit.0)?;
    let (snap, mod_tree, dm) = now;
    let (st, mod_tree) = (parsed.tree(), mod_tree.unwrap_or(&snap.mod_tree));
    let in_texts = RidxV5ItemDb::view(ws, &engine.src, &engine.state).within(now);
    let db = RidxV5ItemDb::view(ws, &engine.src, &engine.state).reading(parsed).within(now);
    let here = st.covering(at.checked_sub(1)? as usize);
    let around = || std::iter::once(here).chain(st.ancestors(here));
    let mut names = FileNameRes::new();
    dm.resolve_fn_paths_into(&db, mod_tree, cache, unit.1, st, around().find(|&node| st.kind(node).is_item()).unwrap_or(st.root()), &mut names);
    let module = mod_tree.module_around(&db, st, unit.1, at).unwrap_or(ModuleId::ROOT);
    let mut members = Members::new((&db, &in_texts), (dm, mod_tree), (&names, module, here), (parsed, &unit.2), &engine.hidden);
    let is_known = match before {
        Before::Head(of) => members.of_type(of),
        Before::Object(name) => match target_at(&names, name)? {
            ResTarget::Def { def, local, .. } => members.of_type(ImplTargetKey::Dyn(number_of(def, local))) && members.of_bounds(vec![number_of(def, local)]),
            _ => false,
        },
        Before::Name(name) => {
            let in_use = around().any(|node| st.kind(node) == K::Use);
            // `str` can be a module and a type, `use std::str; str::from_utf8(str::trim(…).as_bytes())`.
            members.arguments_at(name);
            let is_known = members.of_target(target_at(&names, name)?, in_use);
            if let Some(of) = PrimTy::from_name(word_at(st.src, name)).filter(|_| !in_use && !is_behind_colons(st, name)) {
                members.of_type(ImplTargetKey::Prim(of));
            }
            is_known
        }
    };
    Some((members.found, is_known))
}

/// Whether a type stands in `node`, once that tells.
fn stands_for_type(st: &SyntaxTree<'_>, node: NodeId) -> Option<Option<bool>> {
    match st.kind(node) {
        K::Path | K::PathSegment | K::Error => None,
        K::GenericArgList | K::TypeArg | K::TypeBound | K::TypeBoundList | K::RetType => Some(Some(true)),
        // The fields of a struct are not parsed.
        K::TokenTree if st.parent(node).is_some_and(|of| matches!(st.kind(of), K::Struct | K::Union)) => Some(Some(true)),
        kind if kind.is_type() => Some(Some(true)),
        kind if kind.is_expr() || kind.is_pat() => Some(Some(false)),
        _ => Some(None),
    }
}

/// What the name at byte `name` stands for where another one follows it.
fn target_at(names: &FileNameRes, name: u32) -> Option<ResTarget> {
    let found = names.ref_at_offset(name)?;
    let is_value = |kind| matches!(kind, IK::Fn | IK::Const | IK::Static | IK::AssocFn | IK::AssocConst | IK::Macro);
    let can_go_on = |target: &ResTarget| !matches!(target, ResTarget::Local(_)) && !matches!(target, ResTarget::Def { kind, .. } if is_value(*kind));
    names.refs_at_span(found.start, found.end).iter().map(|found| found.target).find(can_go_on)
}

fn word_at(text: &str, start: u32) -> &str {
    let rest = text.get(start as usize..).unwrap_or_default();
    &rest[..rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len())]
}

/// Whether a path can go on behind `token`.
fn is_name(token: &Token) -> bool {
    matches!(token.kind, T::Ident | T::RawIdent | T::SelfType | T::SelfKw | T::Super | T::Crate)
}

/// The tokens that end before byte `end`, the last one first, without blanks and comments.
fn back_from<'t>(st: &'t SyntaxTree<'_>, end: u32) -> impl Iterator<Item = &'t Token> {
    st.tokens[..st.tokens.partition_point(|token| token.start < end)].iter().rev().filter(|token| !token.is_trivia())
}

fn is_behind_colons(st: &SyntaxTree<'_>, name: u32) -> bool {
    back_from(st, name).next().is_some_and(|token| token.kind == T::Colon)
}

/// What stands before the `::` that ends before byte `at`, or before the name that is being typed there.
fn before_colons(st: &SyntaxTree<'_>, at: u32) -> Option<Before> {
    let tokens: Vec<&Token> = back_from(st, at).collect();
    let typed = usize::from(tokens.first().is_some_and(|token| (is_name(token) || token.kind.is_keyword()) && token.end >= at));
    let is = |i: usize, kind: T| tokens.get(i).is_some_and(|token| token.kind == kind);
    if !is(typed, T::Colon) || !is(typed + 1, T::Colon) {
        return None;
    }
    let close = typed + 2;
    let name = |i: usize| tokens.get(i).filter(|token| is_name(token)).map(|token| token.start);
    if !is(close, T::Gt) {
        return name(close).map(Before::Name);
    }
    // The tokens in the brackets, those in other brackets left out. `->` closes nothing.
    let (mut depth, mut open, mut own) = (0, close, Vec::new());
    loop {
        let token = tokens.get(open)?;
        match token.kind {
            T::Gt if !is(open + 1, T::Minus) => depth += 1,
            T::RParen | T::RBracket | T::RBrace => depth += 1,
            T::Lt | T::LParen | T::LBracket | T::LBrace => depth -= 1,
            _ if depth == 1 => own.push(open),
            _ => {}
        }
        if depth == 0 {
            break;
        }
        // The bracket of what is in brackets itself: `[` of `[u8]`.
        if depth == 1 && matches!(token.kind, T::LParen | T::LBracket) {
            own.push(open);
        }
        open += 1;
    }
    // The arguments of a name: `Vec::<u8>::`, and in a type `Vec<u8>::`, which is an error, but tells as much.
    let of_arguments = if is(open + 1, T::Colon) && is(open + 2, T::Colon) { open + 3 } else { open + 1 };
    if let Some(start) = name(of_arguments) {
        return Some(Before::Name(start));
    }
    let last_name = || own.iter().find(|&&i| is_name(tokens[i])).map(|&i| tokens[i].start);
    if own.iter().any(|&i| tokens[i].kind == T::As) {
        return last_name().map(Before::Name);
    }
    let is_mut = own.iter().any(|&i| tokens[i].kind == T::Mut);
    let &first = own.last()?;
    match tokens[first].kind {
        T::Dyn => {
            // The first of its traits.
            let end = own.iter().rposition(|&i| tokens[i].kind == T::Plus).map_or(0, |plus| plus + 1);
            own[end..].iter().find(|&&i| is_name(tokens[i])).map(|&i| Before::Object(tokens[i].start))
        }
        T::Amp => Some(Before::Head(ImplTargetKey::Ref { is_mut })),
        T::Star => Some(Before::Head(ImplTargetKey::Ptr { is_mut })),
        T::LBracket => {
            let mut depth = 0;
            let is_array = tokens[close..=first].iter().rev().any(|token| {
                depth += i32::from(token.kind == T::LBracket) - i32::from(token.kind == T::RBracket);
                depth == 1 && token.kind == T::Semi
            });
            Some(Before::Head(if is_array { ImplTargetKey::Array } else { ImplTargetKey::Slice }))
        }
        _ => last_name().map(Before::Name),
    }
}

#[cfg(test)]
mod tests {
    use super::{before_colons, word_at, Before};
    use ridx_syntax::name_res::ImplTargetKey as Key;

    /// What stands before the `|`, a name as it is written.
    fn before(text: &str) -> Result<String, Option<Key>> {
        let (head, tail) = text.split_once('|').unwrap();
        let whole = [head, tail].concat();
        match before_colons(&ridx_syntax::parse(&whole), head.len() as u32).ok_or(None)? {
            Before::Name(start) => Ok(word_at(&whole, start).to_string()),
            Before::Object(start) => Ok(format!("dyn {}", word_at(&whole, start))),
            Before::Head(of) => Err(Some(of)),
        }
    }

    #[test]
    fn the_last_name_before_the_colons() {
        for (text, name) in [
            ("fn f() { Kind::| }", "Kind"),
            ("fn f() { a::Kind::ma|de }", "Kind"),
            ("fn f() { a::Kind :: | }", "Kind"),
            ("fn f() { Vec::<u8>::ne| }", "Vec"),
            ("fn f() { Vec::<fn(u8) -> Of<u8>>::| }", "Vec"),
            ("fn f() -> Vec<Of<u8>>::| {}", "Vec"),
            ("fn f() { <T as Of<u8>>::| }", "Of"),
            ("fn f() { <T as Of<fn() -> u8>>::ma| }", "Of"),
            ("fn f() { <[u8; 2] as a::Of>::| }", "Of"),
            ("fn f() { <Vec<u8>>::| }", "Vec"),
            ("fn f() { return <Vec<u8>>::| }", "Vec"),
            ("fn f() { Self::| }", "Self"),
            ("fn f(a: Result<Self::Ou|, u8>);", "Self"),
            ("use crate::|", "crate"),
            ("fn f() { <dyn Any + Send>::| }", "dyn Any"),
            ("fn f() { <dyn a::Of<u8> + Send>::| }", "dyn Of"),
        ] {
            assert_eq!(before(text), Ok(name.to_string()), "{text}");
        }
    }

    #[test]
    fn a_type_without_a_name_and_nothing() {
        for (text, of) in [
            ("fn f() { <[u8]>::| }", Some(Key::Slice)),
            ("fn f() { <[Vec<u8>; 2]>::ma| }", Some(Key::Array)),
            ("fn f() { <[[u8; 2]]>::| }", Some(Key::Slice)),
            ("fn f() { <&str>::| }", Some(Key::Ref { is_mut: false })),
            ("fn f() { <&'a mut str>::| }", Some(Key::Ref { is_mut: true })),
            ("fn f() { <*const u8>::| }", Some(Key::Ptr { is_mut: false })),
            ("fn f() { made| }", None),
            ("fn f() { a: | }", None),
            ("use ::|", None),
            ("::|", None),
        ] {
            assert_eq!(before(text), Err(of), "{text}");
        }
    }
}
