/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Variables that a block declares once for each configuration: `#[cfg(unix)] let flags = 1; #[cfg(not(unix))] let flags = 2;`, or again for one of
//! them: `#[cfg(unix)] let flags = flags | 4;`. What comes behind names either of them.

use crate::lsp::index_view::{can_be_without, conditions_around, Condition, Macros};
use ridx_format::raw_names;
use ridx_syntax::name_res::can_leave_out;
use ridx_syntax::{parse, NodeId, SyntaxKind as K, SyntaxTree};
use std::collections::BTreeSet;
use std::ops::Range;

/// A name of such a variable.
#[derive(Debug, PartialEq)]
pub(super) struct Other {
    pub at: usize,
    /// The value that it is in, of a `let` that declares it again. What is declared in there is another variable.
    pub value: Option<Range<usize>>,
}

/// Where `text` has names of the variables that are there in other configurations in place of the one that is declared at the byte `declared` and has
/// the places `all`.
pub(super) fn others(text: &str, declared: usize, all: &[usize]) -> Vec<Other> {
    if !text.contains("cfg") {
        return Vec::new();
    }
    let tree = parse(text);
    let other = |at: usize| Other { at, value: None };
    let mut found: Vec<Other> = side_by_side(&tree, declared).into_iter().map(|name| other(name.start)).collect();
    let name = raw_names::token_at(text, declared).map_or("", |name| raw_names::of_token(&text[name]));
    // The one that the value of another names is declared again there, for one configuration.
    for &at in all {
        // Not a variable of the value itself: `let x = { let x = 1; x };`.
        let outer = statements_at(&tree, at).filter(|&statement| !tree.range(statement).contains(&declared));
        let again = outer.filter(|&statement| is_conditional(&tree, statement)).flat_map(|statement| self::declared(&tree, statement));
        found.extend(again.filter(|own| own.start != at && raw_names::is_token_of(&text[own.clone()], name)).map(|own| other(own.start)));
    }
    if let Some(statement) = statements_at(&tree, declared).next().filter(|&statement| is_conditional(&tree, statement)) {
        let own = self::declared(&tree, statement);
        // What the value declares, the parameter of a closure say, is none of the names before it.
        let behind = own.iter().map(|name| name.end).max().filter(|_| own.iter().any(|name| name.start == declared));
        let value = behind.map_or(0..0, |behind| behind..tree.range(statement).end);
        found.extend(raw_names::places(&text[value.clone()], name).map(|name| Other { at: value.start + name.start, value: Some(value.clone()) }));
    }
    found.retain(|other| !all.contains(&other.at));
    found
}

/// The `let`s that the byte `at` is in, the innermost first.
fn statements_at<'t>(tree: &'t SyntaxTree<'_>, at: usize) -> impl Iterator<Item = NodeId> + 't {
    let node = tree.covering(at);
    std::iter::once(node).chain(tree.ancestors(node)).filter(|&node| tree.kind(node) == K::LetStmt)
}

/// The names of the variables that the block declares for other configurations in place of the one with the name at the byte `at`: what comes behind
/// both can name either.
fn side_by_side(tree: &SyntaxTree<'_>, at: usize) -> Vec<Range<usize>> {
    let text = tree.src;
    let node = tree.covering(at);
    let statement = std::iter::once(node).chain(tree.ancestors(node)).take_while(|&node| tree.kind(node) != K::BlockExpr).find(|&node| tree.kind(node) == K::LetStmt);
    let Some((statement, block)) = statement.and_then(|statement| Some((statement, tree.parent(statement)?))) else { return Vec::new() };
    let Some(name) = declared(tree, statement).into_iter().find(|name| name.start == at).map(|name| raw_names::of_token(&text[name])) else { return Vec::new() };
    let of_name = |statement: NodeId| declared(tree, statement).into_iter().find(|own| raw_names::is_token_of(&text[own.clone()], name));
    let lets = tree.children(block).filter(|&part| tree.kind(part) == K::LetStmt);
    let lets: Vec<(Range<usize>, BTreeSet<Condition>)> = lets.filter_map(of_name).map(|name| (name.clone(), conditions_around(tree, name.start, &Macros::new()))).collect();
    let Some(own) = lets.iter().position(|(name, _)| name.start == at) else { return Vec::new() };
    // One is still there behind another when those from it to that do not hide it in each configuration.
    let is_seen = |first: usize, last: usize| {
        let later: Vec<_> = lets[first + 1..=last].iter().map(|(_, conditions)| conditions.clone()).collect();
        can_be_without(&lets[first].1, &later)
    };
    let others = (0..lets.len()).filter(|&other| other != own && is_seen(own.min(other), own.max(other)));
    others.map(|other| lets[other].0.clone()).collect()
}

/// The names that the pattern of `statement` declares.
fn declared(tree: &SyntaxTree<'_>, statement: NodeId) -> Vec<Range<usize>> {
    let pattern = tree.children(statement).find(|&part| tree.kind(part) != K::Attr);
    let bindings = pattern.into_iter().flat_map(|pattern| tree.descendants(pattern)).filter(|&node| tree.kind(node) == K::IdentPat);
    bindings.filter_map(|node| tree.child(node, K::Name)).map(|name| tree.range(name)).collect()
}

fn is_conditional(tree: &SyntaxTree<'_>, statement: NodeId) -> bool {
    let mut attributes = tree.children(statement).take_while(|&part| tree.kind(part) == K::Attr);
    attributes.any(|attribute| can_leave_out(tree.src, tree.tokens_of(attribute)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, mark: &str) -> usize {
        text.find(&mark.replace('|', "")).unwrap() + mark.find('|').unwrap()
    }

    #[test]
    fn a_variable_for_each_configuration() {
        let lines =
            |text: &str, mark: &str| -> Vec<usize> { side_by_side(&parse(text), at(text, mark)).into_iter().map(|name| text[..name.start].matches('\n').count()).collect() };
        let text = "fn a() {\n#[cfg(unix)]\nlet x = 1;\n#[cfg(not(unix))]\nlet (mut x, y) = (2, 3);\nx;\n{ #[cfg(unix)] let x = 4; }\nlet x = 5;\nlet z = 6;\n#[cfg(unix)]\nlet x = x + 7;\n}\n";
        assert_eq!((lines(text, "let |x = 1"), lines(text, "(mut |x, y)")), (vec![4], vec![2]));
        // The second of these takes the place of the first in one configuration only.
        assert_eq!((lines(text, "let |x = 5"), lines(text, "let |x = x + 7")), (vec![10], vec![7]));
        for mark in ["let |x = 4", "(mut x, |y)", "let |z", "x = |x + 7"] {
            assert!(lines(text, mark).is_empty(), "{mark}");
        }
        assert!(lines("fn a() {\n#[allow(unused)]\nlet x = 1;\nlet x = 2; // cfg\n}\n", "let |x = 2").is_empty());
        // The second one hides the first wherever that is.
        let text = "fn a() {\n#[cfg(unix)]\nlet x = 1;\n#[cfg(unix)]\nlet x = 2;\n#[cfg(windows)]\nlet x = 3;\n}\n";
        assert_eq!((lines(text, "|x = 1"), lines(text, "|x = 2"), lines(text, "|x = 3")), (vec![], vec![6], vec![4]));
    }

    #[test]
    fn a_parameter_that_is_declared_again() {
        let text = "fn a(x: u8, y: u8) {\n    #[cfg(unix)]\n    let x = { let z = x + 1; (y, z) };\n    let y = y + 2;\n    (x, y)\n}\n";
        let (declared, used, again) = (at(text, "|x: u8"), at(text, "|x + 1"), at(text, "let |x"));
        assert_eq!(others(text, declared, &[declared, used]), [Other { at: again, value: None }]);
        let value = text.find(" = { let").unwrap()..text.find("    let y").unwrap() - 1;
        assert_eq!(others(text, again, &[again, at(text, "(|x, y)")]), [Other { at: used, value: Some(value) }]);
        let inner = "fn a(y: u8) {\n    #[cfg(unix)]\n    let x = { let x = 1; x };\n    x + y\n}\n";
        assert!(others(inner, at(inner, "{ let |x"), &[at(inner, "{ let |x"), at(inner, "; |x }")]).is_empty());
        let closure = "fn a(x: u8) {\n    #[cfg(unix)]\n    let pair = (|x: u8| x, x);\n}\n";
        let parameter = closure.find("|x: u8|").unwrap() + 1;
        assert!(others(closure, parameter, &[parameter, closure.find(" x, x)").unwrap() + 1]).is_empty());
        let declared = at(text, "|y: u8");
        assert!(others(text, declared, &[declared, at(text, "(|y, z"), at(text, "|y + 2")]).is_empty());
    }
}
