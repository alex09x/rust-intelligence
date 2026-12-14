/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `ridx/structuralReplace` (prod-code, issue #39): the rule, the match on syntax trees, the replacement's text.

use super::matcher::{matches, Bound};
use super::rule::{fill, respell, Rule, Shape, Slot};
use ridx_syntax::parse;

/// The text of each node of `src` the rule's pattern matches, with its bindings, outermost first.
fn found(rule: &str, src: &str) -> Vec<String> {
    let rule = Rule::parse(rule).unwrap();
    let pat = parse(&rule.source);
    let root = rule.root(&pat).unwrap();
    let tree = parse(src);
    let mut out = Vec::new();
    for id in tree.descendants(tree.root()) {
        let mut bound = Bound::default();
        if tree.kind(id) == pat.kind(root) && matches(&pat, root, &tree, id, &mut bound) {
            let binds: Vec<String> = bound.placeholders.iter().map(|(n, b)| format!("{n}={}", tree.text(*b))).collect();
            out.push(format!("{} [{}]", tree.text(id), binds.join(", ")));
        }
    }
    out
}

#[test]
fn test_rules_parse_or_say_why_not() {
    assert_eq!(Rule::parse("$a.unwrap() ==>> $a.expect(\"x\")").unwrap().shape, Shape::Expr);
    assert_eq!(Rule::parse("Vec<$t> ==>> Box<[$t]>").unwrap().shape, Shape::Type);
    assert!(Rule::parse("foo($a)").unwrap_err().contains("pattern ==>> replacement"));
    assert!(Rule::parse("foo( ==>> x").unwrap_err().contains("neither one Rust expression nor one type"));
    assert!(Rule::parse("${a:kind} ==>> x").unwrap_err().contains("not supported"));
    assert!(Rule::parse("f($a) ==>> g($b)").unwrap_err().contains("`$b`"));
    assert!(Rule::parse("f($) ==>> g()").unwrap_err().contains("names no placeholder"));
}

/// A call over several lines matches, a comment does not, a placeholder takes a whole expression, and one used twice
/// takes the same text twice.
#[test]
fn test_the_pattern_matches_syntax_not_text() {
    let src = "fn f() {\n    // name(9, 9)\n    let s = \"name(8, 8)\";\n    name(1,\n        x + 2);\n    name(3, 3);\n}\n";
    assert_eq!(found("name($a, $b) ==>> name($b, $a)", src), ["name(1,\n        x + 2) [a=1, b=x + 2]", "name(3, 3) [a=3, b=3]"]);
    assert_eq!(found("name($a, $a) ==>> twice($a)", src), ["name(3, 3) [a=3]"]);
    assert_eq!(found("$r.unwrap() ==>> $r.expect(\"x\")", "fn f() { a.b().unwrap(); }\n"), ["a.b().unwrap() [r=a.b()]"]);
    assert!(found("$r.unwrap() ==>> x", "fn f() { a.unwrap_or(1); }\n").is_empty(), "another method");
}

/// A receiver or an operand that does not bind tightly is put in parentheses; a whole argument is not.
#[test]
fn test_the_replacement_keeps_an_expression_one_operand() {
    let value = |name: &str, slot: Slot| if slot == Slot::Part { format!("({name})") } else { name.to_string() };
    assert_eq!(fill("$a.expect(\"x\")", value), "(a).expect(\"x\")");
    assert_eq!(fill("g($b, $a)", value), "g(b, a)");
    assert_eq!(fill("let v = $a;", value), "let v = a;");
    assert_eq!(fill("$a + 1", value), "(a) + 1");
}

/// A path the replacement spells as the pattern does keeps the match's spelling, only where it is the whole path.
#[test]
fn test_a_path_keeps_the_spelling_of_the_match() {
    assert_eq!(respell("name($b, $a)", "name", "m::name"), "m::name($b, $a)");
    assert_eq!(respell("x.name($a) + rename($a) + $name + a::name(1)", "name", "m::name"), "x.name($a) + rename($a) + $name + a::name(1)");
}
