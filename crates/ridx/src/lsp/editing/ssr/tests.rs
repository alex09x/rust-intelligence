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
use super::rule::{Rule, Shape};
use super::{resolve, Parsed, Run};
use ridx_syntax::parse;

/// The text of each node of `src` the rule's first reading matches, with its bindings, outermost first.
fn found(rule: &str, src: &str) -> Vec<String> {
    let rule = Rule::parse(rule).unwrap();
    let r = Parsed::new(&rule.readings[0]).unwrap();
    let tree = parse(src);
    let mut out = Vec::new();
    for id in tree.descendants(tree.root()) {
        let mut bound = Bound::default();
        if tree.kind(id) == r.pat.kind(r.pat_root) && matches(&r.pat, r.pat_root, &tree, id, &mut bound) {
            let binds: Vec<String> = bound.placeholders.iter().map(|(n, b)| format!("{n}={}", tree.text(*b))).collect();
            out.push(format!("{} [{}]", tree.text(id), binds.join(", ")));
        }
    }
    out
}

/// `src` rewritten by a rule whose names are placeholders and methods only (no index needed to resolve them).
fn rewritten(rule: &str, src: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let shard = dir.path().join("w.ridx");
    ridx_format::IndexWriter::new("w", "0.1.0").write_to(&mut std::fs::File::create(&shard).unwrap()).unwrap();
    let ws = ridx_format::WorkspaceIndex::open(&shard).unwrap();
    let rule = Rule::parse(rule).unwrap();
    let readings: Vec<Parsed> = rule.readings.iter().filter_map(Parsed::new).collect();
    let mut targets = resolve::Targets::new(&ws, "/w/src/lib.rs".to_string(), String::new());
    let tree = parse(src);
    let mut run = Run { readings: &readings, tree: &tree, ws: &ws, file: "/w/src/lib.rs", fresh: true, targets: &mut targets, count: 0 };
    run.rewrite(tree.root(), true).unwrap()
}

#[test]
fn test_rules_parse_or_say_why_not() {
    assert_eq!(Rule::parse("$a.unwrap() ==>> $a.expect(\"x\")").unwrap().readings[0].shape, Shape::Expr);
    let vec = Rule::parse("Vec<$t> ==>> Box<[$t]>").unwrap();
    assert_eq!(vec.readings.iter().map(|r| r.shape).collect::<Vec<_>>(), [Shape::Type]);
    assert!(Rule::parse("foo($a)").unwrap_err().contains("pattern ==>> replacement"));
    assert!(Rule::parse("foo( ==>> x").unwrap_err().contains("neither one Rust expression nor one type"));
    assert!(Rule::parse("${a:kind} ==>> x").unwrap_err().contains("not supported"));
    assert!(Rule::parse("f($a) ==>> g($b)").unwrap_err().contains("`$b`"));
    assert!(Rule::parse("f($) ==>> g()").unwrap_err().contains("names no placeholder"));
    // Review of f193e5be: the replacement is Rust too; a `$` in a literal is text; a type that is an expression too.
    assert!(Rule::parse("f($x) ==>> ???").unwrap_err().contains("replacement"));
    assert!(Rule::parse("1 ==>> \"$\"").is_ok());
    assert!(Rule::parse("f(\"$x\") ==>> g()").is_ok(), "no placeholder in a string");
    // ocr review of 5bc919ae: the separator and a constraint in a literal are text.
    let quoted = Rule::parse("foo(\"==>>\") ==>> bar()").unwrap();
    assert_eq!(quoted.readings[0].pattern.source.matches("==>>").count(), 1, "{quoted:?}");
    assert!(Rule::parse("1 ==>> \"${value}\"").is_ok());
    let both = Rule::parse("&$t ==>> $t").unwrap();
    assert_eq!(both.readings.iter().map(|r| r.shape).collect::<Vec<_>>(), [Shape::Expr, Shape::Type]);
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
    // Review of f193e5be: generic arguments of every segment take part.
    assert_eq!(found("Foo::<$t>::new() ==>> make::<$t>()", "fn f() { Foo::<u8>::new(); }\n"), ["Foo::<u8>::new() [t=u8]"]);
    assert!(found("Foo::<u8>::new() ==>> x", "fn f() { Foo::<String>::new(); }\n").is_empty());
    assert!(found("Foo::<$t>::new() ==>> x", "fn f() { new(); }\n").is_empty(), "no segment to give `$t`");
}

/// A placeholder, and the replacement as a whole, stay one operand where they stand; a whole argument or value gets
/// no parentheses (review of f193e5be).
#[test]
fn test_the_replacement_keeps_its_operands_whole() {
    let add = "$a.wrapping_add($b) ==>> $a + $b";
    assert_eq!(rewritten(add, "fn f() { 2 * n.wrapping_add(1); }\n"), "fn f() { 2 * (n + 1); }\n");
    assert_eq!(rewritten(add, "fn f() { let x = n.wrapping_add(1); g(n.wrapping_add(2)); }\n"), "fn f() { let x = n + 1; g(n + 2); }\n");
    assert_eq!(rewritten(add, "fn f() { n.wrapping_add(1) + 2; }\n"), "fn f() { n + 1 + 2; }\n", "left of the same precedence");
    assert_eq!(rewritten("$a.saturating_neg() ==>> 0 - $a", "fn f() { n.saturating_neg().saturating_neg(); }\n"), "fn f() { 0 - (0 - n); }\n");
    assert_eq!(rewritten("$a.check($x) ==>> (true == $x)", "fn f() { a.check(x < y); }\n"), "fn f() { (true == (x < y)); }\n");
    assert_eq!(rewritten("$a.unwrap() ==>> $a.expect(\"x\")", "fn f() { (a + b).unwrap(); a.b().unwrap(); }\n"), "fn f() { (a + b).expect(\"x\"); a.b().expect(\"x\"); }\n");
    assert_eq!(rewritten("$a.unwrap() ==>> $a.expect(\"x\")", "fn f() { a.b().unwrap().unwrap(); }\n"), "fn f() { a.b().expect(\"x\").expect(\"x\"); }\n");
    assert_eq!(rewritten("$a.neg() ==>> -$a", "fn f() { x.y().neg(); (a - b).neg(); }\n"), "fn f() { -x.y(); -(a - b); }\n");
    // A type rule in a type's place.
    assert_eq!(rewritten("&$t ==>> $t", "fn f(x: &u32) {}\n"), "fn f(x: u32) {}\n");
}

/// `ridx/modulePath` (issue #39), review of f193e5be: a file one crate mounts twice (`#[path = "two.rs"] mod x;` and
/// `mod y;`) is no one module, while an inline module of a file does not make it two.
#[test]
fn test_a_file_mounted_twice_has_no_one_module_path() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = ridx_format::IndexWriter::new("c", "0.1.0");
    for (id, file, path, kind) in [
        (1, "/w/src/two.rs", "x::g", ridx_format::DefKind::Fn),
        (2, "/w/src/two.rs", "y::g", ridx_format::DefKind::Fn),
        (3, "/w/src/plain.rs", "plain::h", ridx_format::DefKind::Fn),
        (4, "/w/src/plain.rs", "plain::tests", ridx_format::DefKind::Mod),
        (5, "/w/src/plain.rs", "plain::tests::t", ridx_format::DefKind::Fn),
        (6, "/w/src/deep.rs", "a::k", ridx_format::DefKind::Fn),
        (7, "/w/src/deep.rs", "outer::b::k", ridx_format::DefKind::Fn),
    ] {
        w.add_definition(ridx_format::RawDefinition {
            def_id: id,
            kind,
            visibility: 0,
            is_macro_expansion: false,
            file: file.to_string(),
            name: path.rsplit("::").next().unwrap().to_string(),
            start_line: id,
            start_col: 1,
            end_line: id,
            end_col: 2,
            path: path.to_string(),
            signature: None,
        });
    }
    let shard = dir.path().join("c.ridx");
    w.write_to(&mut std::fs::File::create(&shard).unwrap()).unwrap();
    let ws = ridx_format::WorkspaceIndex::open(&shard).unwrap();
    let two = crate::lsp::ridx_methods::module_path(Some(&ws), "/w/src/two.rs").unwrap_err();
    assert!(format!("{two:?}").contains("`c::x`, `c::y`"), "{two:?}");
    assert_eq!(crate::lsp::ridx_methods::module_path(Some(&ws), "/w/src/plain.rs").unwrap(), "c::plain");
    // ocr review of 5bc919ae: mounted at two depths, `a` and `outer::b`, it is two modules too.
    let deep = crate::lsp::ridx_methods::module_path(Some(&ws), "/w/src/deep.rs").unwrap_err();
    assert!(format!("{deep:?}").contains("`c::a`, `c::outer::b`"), "{deep:?}");
}
