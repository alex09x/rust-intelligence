/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The conditions of `#[cfg(…)]`s, and which of them code is behind.

use crate::live::{branches, inside_call, Branch};
use ridx_syntax::name_res::{decode_str_literal, parts_with_attributes};
use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, Token, TokenKind as T};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

/// The conditions that macros put around what they are called with, by the names of the macros.
pub(in crate::lsp) type Macros = BTreeMap<String, BTreeSet<Condition>>;

/// What is between the brackets of a `#[cfg(…)]`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::lsp) enum Condition {
    /// `unix`, or `target_os = "linux"` with its value.
    Is(Flag),
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Not(Box<Condition>),
}

pub(in crate::lsp) type Flag = (String, Option<String>);

impl Condition {
    /// Whether it holds on one system only, or on some that it names.
    pub fn names_system(&self) -> bool {
        match self {
            Self::Is((name, value)) => name == "target_os" && value.is_some(),
            Self::All(all) => all.iter().any(Self::names_system),
            Self::Any(all) => !all.is_empty() && all.iter().all(Self::names_system),
            Self::Not(_) => false,
        }
    }

    pub fn add_systems<'a>(&'a self, all: &mut BTreeSet<&'a str>) {
        match self {
            Self::Is((name, value)) => all.extend(value.as_deref().filter(|_| name == "target_os")),
            Self::All(some) | Self::Any(some) => some.iter().for_each(|one| one.add_systems(all)),
            Self::Not(one) => one.add_systems(all),
        }
    }

    /// Adds the features that it asks for.
    pub fn add_features(&self, all: &mut BTreeSet<String>) {
        match self {
            Self::Is((name, value)) => all.extend(value.clone().filter(|_| name == "feature")),
            Self::All(some) | Self::Any(some) => some.iter().for_each(|one| one.add_features(all)),
            Self::Not(one) => one.add_features(all),
        }
    }

    /// Whether it holds in a build with the tests of a crate, or in one without. `None` when that is up to other flags.
    pub fn holds_in(&self, is_with_tests: bool) -> Option<bool> {
        let all_of = |mut all: std::slice::Iter<'_, Self>, decides: bool| {
            let told = all.try_fold(Some(!decides), |told, one| match one.holds_in(is_with_tests) {
                Some(holds) if holds == decides => Err(()),
                Some(_) => Ok(told),
                None => Ok(None),
            });
            told.unwrap_or(Some(decides))
        };
        match self {
            Self::Is((name, None)) if name == "test" => Some(is_with_tests),
            Self::Is(_) => None,
            Self::All(all) => all_of(all.iter(), false),
            Self::Any(all) => all_of(all.iter(), true),
            Self::Not(one) => one.holds_in(is_with_tests).map(|holds| !holds),
        }
    }

    pub fn has_flag(&self) -> bool {
        match self {
            Self::Is(_) => true,
            Self::All(all) | Self::Any(all) => all.iter().any(Self::has_flag),
            Self::Not(one) => one.has_flag(),
        }
    }
}

/// The tokens of a condition, without those between them.
struct Reader<'t> {
    src: &'t str,
    tokens: &'t [Token],
    /// The byte that the last one read ends at.
    end: usize,
    /// Where each flag stands.
    flags: Vec<(Flag, Range<usize>)>,
    /// Where the conditions without a flag stand, the outermost of each.
    fixed: Vec<(Condition, Range<usize>)>,
}

impl Reader<'_> {
    fn next(&mut self) -> Option<Token> {
        let (first, rest) = self.tokens.split_first()?;
        (self.tokens, self.end) = (rest, first.end as usize);
        Some(*first)
    }

    fn take(&mut self, kind: T) -> bool {
        let is_it = self.tokens.first().is_some_and(|token| token.kind == kind);
        if is_it {
            self.next();
        }
        is_it
    }

    fn condition(&mut self) -> Option<Condition> {
        let (start, known) = (self.tokens.first()?.start as usize, self.fixed.len());
        let condition = self.read()?;
        if !condition.has_flag() {
            self.fixed.truncate(known);
            self.fixed.push((condition.clone(), start..self.end));
        }
        Some(condition)
    }

    fn read(&mut self) -> Option<Condition> {
        let first = self.next()?;
        let name = norm_ident(first.text(self.src)).to_string();
        if self.take(T::LParen) {
            let mut all = Vec::new();
            while !self.take(T::RParen) {
                all.push(self.condition()?);
                if !self.take(T::Comma) && self.tokens.first().is_none_or(|token| token.kind != T::RParen) {
                    return None;
                }
            }
            return match name.as_str() {
                "all" => Some(Condition::All(all)),
                "any" => Some(Condition::Any(all)),
                "not" => Some(Condition::Not(Box::new(all.pop()?))),
                _ => None,
            };
        }
        let (mut value, mut end) = (None, first.end);
        if self.take(T::Eq) {
            let token = self.next()?;
            (value, end) = (Some(decode_str_literal(self.src, token)?.into_owned()), token.end);
        }
        if value.is_none() && matches!(first.kind, T::True | T::False) {
            return Some(if first.kind == T::True { Condition::All(Vec::new()) } else { Condition::Any(Vec::new()) });
        }
        let flag = (name, value);
        self.flags.push((flag.clone(), first.start as usize..end as usize));
        Some(Condition::Is(flag))
    }
}

/// A condition with the places of its flags.
pub(super) struct Placed {
    pub condition: Condition,
    pub flags: Vec<(Flag, Range<usize>)>,
    /// Those of what has no flag, `any()` or `true`.
    pub fixed: Vec<(Condition, Range<usize>)>,
    /// Whether it is one of a `cfg`, and not of a `cfg_attr`.
    is_cfg: bool,
}

/// The conditions of the attributes in `tokens`, in the body of a macro too.
pub(super) fn conditions(src: &str, tokens: &[Token]) -> Vec<Placed> {
    let tokens: Vec<Token> = tokens.iter().filter(|token| !token.is_trivia()).copied().collect();
    let is = |at: Option<usize>, kind: T| at.and_then(|at| tokens.get(at)).is_some_and(|token| token.kind == kind);
    let is_attribute = |at: usize| is(at.checked_sub(1), T::LBracket) && (is(at.checked_sub(2), T::Hash) || is(at.checked_sub(2), T::Bang) && is(at.checked_sub(3), T::Hash));
    let mut found = Vec::new();
    (0..tokens.len()).filter(|&at| is_attribute(at)).for_each(|at| _ = add_condition(src, &tokens[at..], &[], &mut found));
    found
}

/// Adds the condition that `tokens` start with, of `cfg(…)` or of `cfg_attr(…, …)` with those behind it. It is there when all of `outer` hold.
fn add_condition(src: &str, tokens: &[Token], outer: &[Condition], found: &mut Vec<Placed>) -> Option<()> {
    let name = norm_ident(tokens.first()?.text(src));
    if !matches!(name, "cfg" | "cfg_attr") || tokens.get(1)?.kind != T::LParen {
        return None;
    }
    let mut reader = Reader { src, tokens: &tokens[2..], end: 0, flags: Vec::new(), fixed: Vec::new() };
    let condition = reader.condition()?;
    let Reader { tokens: rest, flags, fixed, .. } = reader;
    if name == "cfg" {
        // `#[cfg_attr(a, cfg(b))]` is `#[cfg(any(not(a), b))]`.
        let not_there = Condition::Not(Box::new(Condition::All(outer.to_vec())));
        let condition = if outer.is_empty() { condition } else { Condition::Any(vec![not_there, condition]) };
        found.push(Placed { condition, flags, fixed, is_cfg: true });
        return Some(());
    }
    let outer = [outer, std::slice::from_ref(&condition)].concat();
    found.push(Placed { condition, flags, fixed, is_cfg: false });
    let mut depth = 0;
    for (at, token) in rest.iter().enumerate() {
        match token.kind {
            T::Comma if depth == 0 => _ = add_condition(src, &rest[at + 1..], &outer, found),
            T::LParen | T::LBracket | T::LBrace => depth += 1,
            T::RParen | T::RBracket | T::RBrace if depth == 0 => break,
            T::RParen | T::RBracket | T::RBrace => depth -= 1,
            _ => {}
        }
    }
    Some(())
}

/// The conditions that `text` has.
pub(super) fn conditions_in(text: &str) -> BTreeSet<Condition> {
    if !text.contains("cfg") {
        return BTreeSet::new();
    }
    conditions(text, &ridx_syntax::lex(text)).into_iter().map(|placed| placed.condition).collect()
}

/// The conditions of the `cfg`s in `tokens`.
pub(in crate::lsp) fn of_cfgs(src: &str, tokens: &[Token]) -> impl Iterator<Item = Condition> {
    conditions(src, tokens).into_iter().filter(|placed| placed.is_cfg).map(|placed| placed.condition)
}

/// The conditions of all code around the byte `at`. The attributes of an item are in it, those of a statement are in front, and one with `!` is
/// about what it is in. `macros`: the conditions that macros put around what they are called with.
pub(in crate::lsp) fn conditions_around(tree: &SyntaxTree<'_>, at: usize, macros: &Macros) -> BTreeSet<Condition> {
    let node = tree.covering(at);
    let mut found = BTreeSet::new();
    let of = |attribute: NodeId| of_cfgs(tree.src, tree.tokens_of(attribute));
    for node in std::iter::once(node).chain(tree.ancestors(node)) {
        let mut before = Vec::new();
        for part in tree.children(node) {
            let is_inner = |attribute: NodeId| tree.tokens_of(attribute).iter().filter(|token| !token.is_trivia()).nth(1).is_some_and(|token| token.kind == T::Bang);
            match tree.kind(part) {
                K::Attr if is_inner(part) => found.extend(of(part)),
                K::Attr => before.push(part),
                _ if tree.range(part).contains(&at) => found.extend(std::mem::take(&mut before).into_iter().flat_map(of)),
                _ => before.clear(),
            }
        }
        let inside = inside_call(tree, node).filter(|(start, inside)| (*start..start + inside.len()).contains(&at));
        let all = inside.map_or_else(Vec::new, |(_, inside)| branches(inside));
        let is_inside = |call: NodeId| tree.child(call, K::TokenTree).is_some_and(|brackets| tree.range(brackets).contains(&at));
        // What the body of `cfg_if!` puts around a branch is written in the call.
        if all.is_empty() && tree.kind(node) == K::MacroCall && is_inside(node) {
            found.extend(macro_of(tree, node).and_then(|name| macros.get(name)).into_iter().flatten().cloned());
        }
        if let Some((start, inside)) = inside {
            let at = at - start;
            let (from, code) = match all.iter().find(|branch| branch.code.contains(&at)) {
                Some(branch) => {
                    found.extend(conditions_of_branch(inside, branch));
                    (branch.code.start, &inside[branch.code.clone()])
                }
                None => (0, inside),
            };
            found.extend(conditions_around(&ridx_syntax::parse(code), at - from, macros));
        }
        // The fields and variants of a type are no nodes.
        let parts = parts_with_attributes(tree, node).into_iter().filter(|part| part.range().contains(&at));
        found.extend(parts.flat_map(|part| part.attributes).flat_map(|attribute| of_cfgs(tree.src, attribute)));
        // Those of an item are in it.
        if !matches!(tree.kind(node), K::SourceFile | K::ItemList | K::BlockExpr) {
            found.extend(tree.children(node).take_while(|&part| tree.kind(part) == K::Attr).flat_map(of));
        }
    }
    found
}

/// The conditions of the code of `branch`, one of a call with `inside`.
pub(super) fn conditions_of_branch<'b>(inside: &'b str, branch: &'b Branch) -> impl Iterator<Item = Condition> + 'b {
    let of = |attribute: &Range<usize>| conditions_in(&inside[attribute.clone()]).pop_first();
    branch.own.as_ref().and_then(of).into_iter().chain(branch.before.iter().filter_map(of).map(|one| Condition::Not(Box::new(one))))
}

/// The conditions around each `compile_error!` of `text`: no build is one where they hold.
pub(super) fn refused_in(text: &str) -> Vec<BTreeSet<Condition>> {
    let mut found = Vec::new();
    if text.contains("cfg") {
        add_refused(text, &BTreeSet::new(), &mut found);
    }
    found
}

fn add_refused(text: &str, outer: &BTreeSet<Condition>, found: &mut Vec<BTreeSet<Condition>>) {
    if !text.contains("compile_error") {
        return;
    }
    let tree = ridx_syntax::parse(text);
    for call in tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::MacroCall) {
        let around = || conditions_around(&tree, tree.range(call).start, &Macros::new()).into_iter().chain(outer.iter().cloned());
        if macro_of(&tree, call) == Some("compile_error") {
            found.extend(Some(around().collect::<BTreeSet<_>>()).filter(|conditions| !conditions.is_empty()));
        } else if let Some((_, inside)) = inside_call(&tree, call) {
            branches(inside).iter().for_each(|branch| add_refused(&inside[branch.code.clone()], &around().chain(conditions_of_branch(inside, branch)).collect(), found));
        }
    }
}

/// The conditions that an attribute of the module whose name starts at the byte `at` gives it the file `file` under, one of those that it names or the usual
/// one: `#[cfg_attr(windows, path = "win.rs")] mod sys;`.
pub(super) fn conditions_of_path(tree: &SyntaxTree<'_>, at: usize, file: &Path) -> BTreeSet<Condition> {
    let node = tree.covering(at);
    let Some(module) = std::iter::once(node).chain(tree.ancestors(node)).find(|&node| tree.kind(node) == K::Module) else { return BTreeSet::new() };
    let mut paths = Vec::new();
    for attribute in tree.children(module).take_while(|&part| tree.kind(part) == K::Attr) {
        let tokens: Vec<Token> = tree.tokens_of(attribute).iter().filter(|token| !token.is_trivia()).copied().collect();
        add_paths(tree.src, tokens.get(2..).unwrap_or_default(), &[], &mut paths);
    }
    let is_it = |path: &str| file.ends_with(path.trim_start_matches(['.', '/', '\\']).replace('\\', "/"));
    let own = |outer: &Vec<Condition>| if let [one] = &outer[..] { one.clone() } else { Condition::All(outer.clone()) };
    let of_it: Vec<&Vec<Condition>> = paths.iter().filter(|(_, path)| is_it(path)).map(|(outer, _)| outer).collect();
    match &of_it[..] {
        [outer] => outer.iter().cloned().collect(),
        // It is told in a way that is not read here.
        [] if paths.iter().any(|(outer, _)| outer.is_empty()) => BTreeSet::new(),
        [] => paths.iter().map(|(outer, _)| Condition::Not(Box::new(own(outer)))).collect(),
        all => BTreeSet::from([Condition::Any(all.iter().map(|outer| own(outer)).collect())]),
    }
}

/// Adds the paths that the attribute `tokens` starts with gives a module, each with the conditions of the `cfg_attr`s that it is in.
fn add_paths(src: &str, tokens: &[Token], outer: &[Condition], found: &mut Vec<(Vec<Condition>, String)>) -> Option<()> {
    let is = |at: usize, kind: T| tokens.get(at).is_some_and(|token| token.kind == kind);
    match norm_ident(tokens.first()?.text(src)) {
        "path" if is(1, T::Eq) => found.push((outer.to_vec(), decode_str_literal(src, *tokens.get(2)?)?.into_owned())),
        "cfg_attr" if is(1, T::LParen) => {
            let mut reader = Reader { src, tokens: &tokens[2..], end: 0, flags: Vec::new(), fixed: Vec::new() };
            let outer = [outer, std::slice::from_ref(&reader.condition()?)].concat();
            let (rest, mut depth) = (reader.tokens, 0);
            for (at, token) in rest.iter().enumerate() {
                match token.kind {
                    T::Comma if depth == 0 => _ = add_paths(src, &rest[at + 1..], &outer, found),
                    T::LParen | T::LBracket | T::LBrace => depth += 1,
                    T::RParen | T::RBracket | T::RBrace if depth == 0 => break,
                    T::RParen | T::RBracket | T::RBrace => depth -= 1,
                    _ => {}
                }
            }
        }
        _ => {}
    }
    Some(())
}

/// The name of the macro that `call` is a call of.
pub(super) fn macro_of<'t>(tree: &SyntaxTree<'t>, call: NodeId) -> Option<&'t str> {
    tree.text(tree.child(call, K::Path)?).rsplit("::").next().map(str::trim)
}

/// The items that `call` puts under a condition, with the byte that they start at: what one of `macros` is called with, or the code of each
/// [branch](Branch).
pub(super) fn items_in<'t>(tree: &SyntaxTree<'t>, call: NodeId, macros: &Macros) -> Vec<(usize, &'t str)> {
    let brackets = tree.child(call, K::TokenTree).filter(|_| tree.kind(call) == K::MacroCall).map(|brackets| tree.range(brackets));
    let Some((start, inside)) = brackets.and_then(|at| Some((at.start + 1, tree.src.get(at.start + 1..at.end.saturating_sub(1))?))) else { return Vec::new() };
    let all = branches(inside);
    if all.is_empty() && macro_of(tree, call).is_some_and(|name| macros.contains_key(name)) {
        return vec![(start, inside)];
    }
    all.into_iter().map(|branch| (start + branch.code.start, &inside[branch.code])).collect()
}

/// The conditions in the bodies of the macros that `text` defines, by their names: `cfg_net! { mod udp; }` has the one of `cfg_net`.
pub(super) fn conditions_of_macros(text: &str) -> Macros {
    if !text.contains("macro_rules") || !text.contains("cfg") {
        return BTreeMap::new();
    }
    let tree = ridx_syntax::parse(text);
    let items = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::MacroRules);
    let named = items.filter_map(|item| Some((tree.text(tree.child(item, K::Name)?).to_string(), item)));
    let with = named.map(|(name, item)| (name, of_cfgs(text, tree.tokens_of(item)).collect::<BTreeSet<_>>()));
    with.filter(|(_, conditions)| !conditions.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_code_is_behind() {
        let set = |texts: &[&str]| texts.iter().flat_map(|text| conditions_in(&format!("#[cfg({text})]"))).collect::<BTreeSet<_>>();
        let text = "macro_rules! cfg_net { ($i:item) => { #[cfg(all(unix, feature = \"net\"))] $i } }\ncfg_net! { mod udp; }\nother! { mod tcp; }\nother! { #[cfg(loom)] mod icmp; }\n#[cfg(windows)]\nuse a::Config;\n\
                    #[cfg_attr(windows, path = \"win.rs\")]\nmod sys;\n#[cfg(debug_assertions)]\nfn stays() { cfg(unix); }\n";
        let macros = conditions_of_macros(text);
        let tree = ridx_syntax::parse(text);
        let around = |mark: &str| conditions_around(&tree, text.find(mark).unwrap(), &macros);
        assert_eq!([around("udp"), around("tcp"), around("icmp")], [set(&["all(unix, feature = \"net\")"]), set(&[]), set(&["loom"])]);
        assert_eq!([around("a::Config"), around("stays"), around("sys")], [set(&["windows"]), set(&["debug_assertions"]), set(&[])]);
        let calls: Vec<_> = tree.children(tree.root()).flat_map(|item| items_in(&tree, item, &macros)).collect();
        assert_eq!(calls, [(text.find(" mod udp").unwrap(), " mod udp; ")]);

        let inside = "mod sys {\n    #![cfg(windows)]\n    fn a() {}\n    fn b() { #[cfg(loom)] c(); d(); #[cfg(test)] { e() } }\n}\n";
        let around = |mark: &str| conditions_around(&ridx_syntax::parse(inside), inside.find(mark).unwrap(), &Macros::new()).len();
        assert_eq!([around("a()"), around("c()"), around("d()"), around("e()")], [1, 2, 1, 2]);
        let of_type = "enum Of { #[cfg(unix)] A, B { #[cfg(loom)] c: u8, #[serde(default)] #[cfg(windows)] d: u8, e: u8 } }\n";
        let around = |mark: &str| conditions_around(&ridx_syntax::parse(of_type), of_type.find(mark).unwrap(), &Macros::new());
        assert_eq!([around("A,"), around("c:"), around("d:"), around("e:")], [set(&["unix"]), set(&["loom"]), set(&["windows"]), set(&[])]);
        let shared = "#[cfg_attr(windows, path = \"all.rs\")]\n#[cfg_attr(unix, path = \"all.rs\")]\n#[cfg_attr(loom, path = \"own.rs\")]\nmod sys;\n";
        let of = |file: &str| conditions_of_path(&ridx_syntax::parse(shared), shared.find("sys").unwrap(), Path::new(file));
        assert_eq!([of("src/all.rs"), of("src/own.rs"), of("src/sys.rs")], [set(&["any(windows, unix)"]), set(&["loom"]), set(&["not(windows)", "not(unix)", "not(loom)"])]);
        let behind = "#[cfg_attr(unix, path = \"a.rs\", cfg(a), cfg_attr(b, cfg(c)))]\nmod sys;\n";
        let expected = set(&["any(not(all(unix)), a)", "any(not(all(unix, b)), c)"]);
        assert_eq!(conditions_around(&ridx_syntax::parse(behind), behind.find("sys").unwrap(), &Macros::new()), expected);
    }
}
