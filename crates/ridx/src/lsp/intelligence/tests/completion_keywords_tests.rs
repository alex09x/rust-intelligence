/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The keyword lists are rust-analyzer 1.98.1's, recorded at the same cursors (`$$`) in a crate's `lib.rs`.

use super::keywords;

const PATHS: [&str; 2] = ["self::", "crate::"];
const LOOPS_AND_IFS: [&str; 9] = ["match", "while", "while let", "loop", "if", "if let", "for", "true", "false"];
const ITEMS: [&str; 15] = ["enum", "mod", "static", "struct", "trait", "union", "use", "impl", "impl for", "extern", "type", "fn", "unsafe", "const", "async"];
const VIS: [&str; 3] = ["pub(crate)", "pub(super)", "pub"];

fn at_with(src: &str, type_certain: bool, crate_root: bool) -> Vec<(&'static str, String)> {
    let cursor = src.find("$$").expect("a cursor");
    keywords(&src.replace("$$", ""), cursor, type_certain, &|| crate_root)
}

fn at(src: &str) -> Vec<(&'static str, String)> {
    at_with(src, false, true)
}

fn labels(src: &str) -> Vec<&'static str> {
    at(src).into_iter().map(|(l, _)| l).collect()
}

fn snippet(src: &str, label: &str) -> Option<String> {
    at(src).into_iter().find(|(l, _)| *l == label).map(|(_, s)| s)
}

fn list(parts: &[&[&'static str]]) -> Vec<&'static str> {
    parts.concat()
}

/// A statement of a block: the loops and conditions, `let`, `return`, then the items a block may declare.
fn statement(extra: &[&'static str]) -> Vec<&'static str> {
    list(&[&PATHS, &LOOPS_AND_IFS, &["letm", "let"], extra, &["return"], &ITEMS])
}

/// A value: `unsafe` and `const` blocks lead, no `let`, no item.
fn value(extra: &[&'static str]) -> Vec<&'static str> {
    list(&[&PATHS, &["unsafe", "const"], &LOOPS_AND_IFS, extra])
}

#[test]
fn test_return_where_a_statement_starts_in_a_function_returning_a_value() {
    // The reported case: `ret` typed on a new line of `main`, between a comment and a macro call.
    let src = "async fn main() -> Result<(), String> {\n    let a = 1;\n    // a comment\n    ret$$\n    info!(\"{}\", a);\n    Ok(())\n}\n";
    assert_eq!(labels(src), statement(&[]));
    assert_eq!(snippet(src, "return").as_deref(), Some("return $0;"));
    assert_eq!(snippet(src, "let").as_deref(), Some("let $1 = $0;"));
    assert_eq!(snippet(src, "match").as_deref(), Some("match $1 {\n    $0\n}"));
    assert_eq!(snippet(src, "fn").as_deref(), Some("fn $1($2) {\n    $0\n}"));
    // An empty line, the tail of the block, after another statement on its line.
    assert_eq!(labels("fn f() -> Result<(), ()> {\n    let a = 1;\n    $$\n    Ok(())\n}\n"), statement(&[]));
    assert_eq!(labels("fn t() -> i32 {\n    $$\n}\n"), statement(&[]));
    assert_eq!(labels("fn f() {\n    let a = 1;\n    a $$\n}\n"), statement(&[]));
}

#[test]
fn test_return_says_whether_a_value_goes_with_it() {
    let ret = |src: &str| snippet(src, "return");
    assert_eq!(ret("fn unit() {\n    let a = 1;\n    $$\n}\n").as_deref(), Some("return;"));
    assert_eq!(ret("fn unit() -> () {\n    $$\n}\n").as_deref(), Some("return;"));
    assert_eq!(ret("fn e() -> i32 {\n    let v = $$;\n    v\n}\n").as_deref(), Some("return $0"));
    assert_eq!(ret("fn k() {\n    if $$ {}\n}\n").as_deref(), Some("return"));
    assert_eq!(ret("impl S {\n    fn m(&self) -> u8 {\n        $$\n        0\n    }\n}\n").as_deref(), Some("return $0;"));
    assert_eq!(ret("fn f() {\n    fn g() -> i32 {\n        $$\n    }\n}\n").as_deref(), Some("return $0;"));
    // A closure and an async block: their declared type, else whether their body ends with a value.
    assert_eq!(ret("fn k() {\n    let f = || $$;\n}\n").as_deref(), Some("return"));
    assert_eq!(ret("fn k() -> Result<(), ()> {\n    let f = |x: i32| {\n        $$\n    };\n    Ok(())\n}\n").as_deref(), Some("return;"));
    assert_eq!(ret("fn f() {\n    let c = |x: i32| -> i32 {\n        $$\n    };\n}\n").as_deref(), Some("return $0;"));
    assert_eq!(ret("fn f() {\n    let c = |x: i32| {\n        $$\n        x + 1\n    };\n}\n").as_deref(), Some("return $0;"));
    assert_eq!(ret("fn f() -> Result<(), ()> {\n    let a = async {\n        $$\n    };\n    Ok(())\n}\n").as_deref(), Some("return;"));
    // Outside of any function nothing returns.
    assert_eq!(labels("const C: i32 = $$;\n"), value(&[]));
    assert_eq!(labels("static S: i32 = $$;\n"), value(&[]));
}

#[test]
fn test_a_value_comes_with_unsafe_and_const_blocks_and_if_with_its_else() {
    let if_else = Some("if $1 {\n    $2\n} else {\n    $0\n}".to_string());
    for src in [
        "fn e() -> i32 {\n    let v = $$;\n    v\n}\n",
        "fn c(x: i32) -> i32 {\n    c($$)\n}\n",
        "fn f(v: Vec<i32>) {\n    v.push($$);\n}\n",
        "struct P { a: i32 }\nfn f() {\n    let p = P { a: $$ };\n}\n",
        "fn f() {\n    let a = [$$];\n}\n",
        "fn f() {\n    let a = ($$);\n}\n",
        "fn f() -> i32 {\n    return $$;\n}\n",
        "fn f() {\n    let a = !$$;\n}\n",
        "fn f() {\n    let a = 1 + $$;\n}\n",
        "fn f(v: Vec<i32>) {\n    let a = v[$$];\n}\n",
        "fn f(o: Option<i32>) {\n    let Some(x) = $$ else { return };\n}\n",
        "fn f() {\n    println!(\"{}\", $$);\n}\n",
    ] {
        assert_eq!(labels(src), value(&["return"]), "{src}");
        assert_eq!(snippet(src, "if"), if_else, "{src}");
        assert_eq!(snippet(src, "unsafe").as_deref(), Some("unsafe {\n    $0\n}"), "{src}");
    }
    assert_eq!(snippet("fn f() {\n    let a = 1 + $$;\n}\n", "if let").as_deref(), Some("if let $1 = $2 {\n    $3\n} else {\n    $0\n}"));
}

#[test]
fn test_an_expression_that_is_no_value_takes_if_without_else() {
    let plain_if = Some("if $1 {\n    $0\n}".to_string());
    for src in [
        "fn m(x: i32) -> i32 {\n    match x {\n        _ => $$,\n    }\n}\n",
        "fn k() {\n    let f = || $$;\n}\n",
        "fn f() {\n    $$ + 1;\n}\n",
        "fn f(o: Option<i32>) {\n    while let Some(x) = $$ {}\n}\n",
    ] {
        assert_eq!(labels(src), value(&["return"]), "{src}");
        assert_eq!(snippet(src, "if"), plain_if, "{src}");
    }
}

#[test]
fn test_a_condition_takes_let_without_its_semicolon() {
    for src in ["fn k() {\n    if $$ {}\n}\n", "fn f() {\n    while $$ {}\n}\n", "fn f(x: i32) {\n    match x {\n        _ if $$ => {}\n        _ => {}\n    }\n}\n"] {
        assert_eq!(labels(src), value(&["letm", "let", "return"]), "{src}");
        assert_eq!(snippet(src, "let").as_deref(), Some("let $1 = $0"), "{src}");
    }
}

#[test]
fn test_after_an_ampersand_raw_and_mut() {
    assert_eq!(labels("fn f() {\n    let a = &$$;\n}\n"), value(&["raw", "mut", "return"]));
    assert_eq!(snippet("fn f() {\n    let a = &$$;\n}\n", "mut").as_deref(), Some("mut "));
    assert_eq!(labels("fn f() {\n    let a = &mut $$;\n}\n"), value(&["return"]));
}

#[test]
fn test_the_value_of_a_let_without_its_semicolon_gets_one_after_a_block() {
    let src = "fn f() {\n    let x = $$\n    let y = 2;\n}\n";
    assert_eq!(snippet(src, "match").as_deref(), Some("match $1 {\n    $0\n};"));
    assert_eq!(snippet(src, "if").as_deref(), Some("if $1 {\n    $2\n} else {\n    $0\n};"));
    assert_eq!(snippet(src, "true").as_deref(), Some("true"));
}

#[test]
fn test_else_after_an_if() {
    for src in [
        "fn a() {\n    if true {\n    } $$\n}\n",
        "fn a() {\n    if true {\n    }\n    el$$\n}\n",
        "fn a() {\n    if true {\n    } else {\n    }\n    $$\n}\n",
        "fn a(b: bool) {\n    if true {\n    } else if b {\n    }\n    $$\n}\n",
    ] {
        assert_eq!(labels(src), statement(&["else", "else if"]), "{src}");
    }
    assert_eq!(snippet("fn a() {\n    if true {\n    } $$\n}\n", "else if").as_deref(), Some("else if $1 {\n    $0\n}"));
}

#[test]
fn test_break_and_continue_in_a_loop_body() {
    for src in [
        "fn l() {\n    loop {\n        $$\n    }\n}\n",
        "fn l() {\n    for i in 0..3 {\n        $$\n    }\n}\n",
        "fn l() {\n    while true {\n        $$\n    }\n}\n",
        "fn f() {\n    'a: loop {\n        $$\n    }\n}\n",
    ] {
        assert_eq!(labels(src), statement(&["continue", "break"]), "{src}");
        assert_eq!(snippet(src, "break").as_deref(), Some("break;"), "{src}");
    }
    let value_in_loop = "fn f() {\n    for i in 0..3 {\n        let a = $$;\n    }\n}\n";
    assert_eq!(labels(value_in_loop), value(&["continue", "break", "return"]));
    assert_eq!(snippet(value_in_loop, "break").as_deref(), Some("break"));
    // A closure's body is not the loop's, nor is a loop's header.
    assert_eq!(labels("fn f() {\n    loop {\n        let c = || $$;\n    }\n}\n"), value(&["return"]));
    assert_eq!(labels("fn f() {\n    for x in $$ {}\n}\n"), value(&["return"]));
    // `break` cannot leave an async block (E0267), where rust-analyzer offers it; a loop inside the block it can.
    let in_async = labels("fn f() {\n    loop {\n        let t = async {\n            $$\n        };\n    }\n}\n");
    assert!(!in_async.contains(&"break") && !in_async.contains(&"continue"), "{in_async:?}");
    let loop_in_async = labels("fn f() {\n    let t = async {\n        loop {\n            $$\n        }\n    };\n}\n");
    assert!(loop_in_async.contains(&"break") && loop_in_async.contains(&"continue"), "{loop_in_async:?}");
}

#[test]
fn test_a_block_of_any_kind_takes_statements() {
    for src in [
        "fn f() {\n    unsafe {\n        $$\n    }\n}\n",
        "fn res() -> Result<(), ()> {\n    {\n        $$\n    }\n    Ok(())\n}\n",
        "fn f(c: bool) -> i32 {\n    let a = if c {\n        $$\n    } else {\n        1\n    };\n    a\n}\n",
    ] {
        assert_eq!(labels(src), statement(&[]), "{src}");
    }
}

#[test]
fn test_a_type_takes_paths_fn_dyn_impl_and_for() {
    let ty = list(&[&PATHS, &["fn", "dyn", "impl", "for"]]);
    for src in ["fn p(x: $$) {}\n", "fn p() {\n    let y: $$ = 0;\n}\n", "fn r() -> $$ {}\n", "fn f(v: Vec<$$>) {}\n", "fn f() {\n    let x = 1 as $$;\n}\n"] {
        assert_eq!(labels(src), ty, "{src}");
    }
    assert_eq!(snippet("fn p(x: $$) {}\n", "fn").as_deref(), Some("fn($1)"));
    assert_eq!(snippet("fn p(x: $$) {}\n", "for").as_deref(), Some("for<$1>"));
    // A struct's fields are left unparsed: the text before the name tells a type.
    assert_eq!(at_with("struct F {\n    a: $$,\n}\n", true, true).into_iter().map(|(l, _)| l).collect::<Vec<_>>(), ty);
    assert!(at("struct F {\n    a: $$,\n}\n").is_empty());
}

#[test]
fn test_a_binding_takes_ref_and_mut() {
    for src in [
        "fn f() {\n    let $$\n}\n",
        "fn f($$) {}\n",
        "impl S {\n    fn f($$) {}\n}\n",
        "fn f() {\n    let c = |$$| 1;\n}\n",
        "fn f() {\n    for $$ in 0..3 {}\n}\n",
        "fn f(x: i32) {\n    match x {\n        $$ => {}\n    }\n}\n",
    ] {
        assert_eq!(labels(src), ["ref", "mut"], "{src}");
    }
    assert_eq!(snippet("fn f() {\n    let $$\n}\n", "ref").as_deref(), Some("ref $0"));
    assert!(labels("fn f() {\n    let mut $$ = 1;\n}\n").is_empty());
}

#[test]
fn test_an_item_list_takes_the_items_its_container_allows() {
    let module = list(&[&VIS, &ITEMS, &PATHS]);
    assert_eq!(labels("$$\n"), module);
    assert_eq!(labels("f$$\n"), module);
    assert_eq!(labels("#[derive(Debug)]\n$$\n"), module);
    assert_eq!(labels("struct A;\n// make it async\n$$\n"), module);
    assert_eq!(labels("mod m {\n    $$\n}\n"), list(&[&VIS, &ITEMS, &PATHS, &["super::"]]));
    assert_eq!(snippet("$$\n", "impl for").as_deref(), Some("impl $1 for $2 {\n    $0\n}"));
    assert_eq!(snippet("$$\n", "pub(crate)").as_deref(), Some("pub(crate) $0"));
    assert_eq!(labels("impl S {\n    $$\n}\n"), list(&[&VIS, &["fn", "unsafe", "const", "async"], &PATHS]));
    assert_eq!(labels("trait U {\n    $$\n}\n"), list(&[&["type", "fn", "unsafe", "const", "async"], &PATHS]));
    assert_eq!(labels("impl T for S {\n    $$\n}\n"), PATHS);
    assert_eq!(labels("extern \"C\" {\n    $$\n}\n"), list(&[&VIS, &["unsafe", "fn", "static"], &PATHS]));
    assert_eq!(snippet("extern \"C\" {\n    $$\n}\n", "fn").as_deref(), Some("fn $1($2);"));
    assert_eq!(snippet("extern \"C\" {\n    $$\n}\n", "static").as_deref(), Some("static $1: $2;"));
    // A foreign item may have a visibility and `unsafe`.
    assert_eq!(labels("extern \"C\" {\n    pub $$\n}\n"), ["unsafe", "fn", "static"]);
    assert_eq!(labels("unsafe extern \"C\" {\n    pub unsafe $$\n}\n"), ["fn", "static"]);
    assert_eq!(snippet("extern \"C\" {\n    pub $$\n}\n", "fn").as_deref(), Some("fn $1($2);"));
}

#[test]
fn test_modifiers_leave_the_items_they_may_start() {
    let after_pub = ["enum", "mod", "static", "struct", "trait", "union", "use", "extern", "type", "fn", "unsafe", "const", "async"];
    assert_eq!(labels("pub $$\n"), after_pub);
    assert_eq!(labels("pub(crate) $$\n"), after_pub);
    assert_eq!(labels("pub(in crate::a) $$\n"), after_pub);
    assert_eq!(labels("async $$\n"), ["unsafe", "fn"]);
    assert_eq!(labels("pub async $$\n"), ["unsafe", "fn"]);
    assert_eq!(labels("unsafe $$\n"), ["async", "fn", "trait", "impl", "impl for", "extern"]);
    assert!(labels("const $$\n").is_empty());
    assert_eq!(labels("impl S {\n    pub $$\n}\n"), ["fn", "unsafe", "const", "async"]);
    // rust-analyzer goes on with a module's items after an ABI, `extern` excepted.
    let after_abi = list(&[&VIS, &["enum", "mod", "static", "struct", "trait", "union", "use", "impl", "impl for", "type", "fn", "unsafe", "const", "async"]]);
    assert_eq!(labels("extern \"C\" $$\n"), after_abi);
    // With anything before `extern`, a function follows.
    for src in ["pub extern \"C\" $$\n", "unsafe extern \"C\" $$\n", "pub(crate) unsafe extern \"C\" f$$\n", "impl S {\n    pub extern \"C\" $$\n}\n"] {
        assert_eq!(labels(src), ["fn"], "{src}");
    }
    // A block declares items too.
    assert_eq!(labels("fn f() {\n    pub $$\n}\n"), after_pub);
    assert_eq!(labels("fn f() {\n    async $$\n}\n"), ["unsafe", "fn"]);
    assert_eq!(labels("fn f() {\n    let a = 1;\n    unsafe $$\n    a\n}\n"), ["async", "fn", "trait", "impl", "impl for", "extern"]);
}

#[test]
fn test_super_from_a_module_that_has_a_parent() {
    let stmt = "fn f() {\n    $$\n}\n";
    assert!(!labels(stmt).contains(&"super::"));
    let from_module_file: Vec<_> = at_with(stmt, false, false).into_iter().map(|(l, _)| l).collect();
    assert_eq!(&from_module_file[..3], ["self::", "crate::", "super::"]);
    assert_eq!(&labels("mod m {\n    fn f() {\n        $$\n    }\n}\n")[..3], ["self::", "crate::", "super::"]);
}

#[test]
fn test_no_keyword_where_no_name_goes() {
    for src in [
        "fn f() {\n    // a $$\n}\n",
        "fn f() {\n    let a = \"b$$\";\n}\n",
        "fn f() {\n    info!(\"a$$\");\n}\n",
        "fn f() {\n    $$::new();\n}\n",
        "fn $$() {}\n",
        "struct $$ {}\n",
    ] {
        assert!(at(src).is_empty(), "{src}: {:?}", at(src));
    }
    assert_eq!(labels("use $$;\n"), PATHS);
    assert_eq!(labels("use r#$$;\n"), PATHS);
    // `r#use` is a name, and what follows it is no import's first segment.
    assert!(labels("use old::r#use as $$;\n").is_empty() && labels("use old::r#use::$$;\n").is_empty());
    // In a nested use tree only `self` names a module.
    assert_eq!(labels("use std::{$$};\n"), ["self"]);
    assert_eq!(labels("use std::{io, $$};\n"), ["self"]);
}

#[test]
fn test_a_name_that_is_written_raw() {
    assert_eq!(labels("fn r#fn(r#type: $$) {}\n"), labels("fn go(kind: $$) {}\n"));
    assert_eq!(labels("fn go() {\n    let r#let = r#$$;\n}\n"), labels("fn go() {\n    let kind = $$;\n}\n"));
    assert_eq!(labels("fn go() {\n    let r#let = r#ty$$pe;\n}\n"), labels("fn go() {\n    let kind = ki$$nd;\n}\n"));
    for name in ["fn r#$$() {}\n", "struct r#ty$$ {}\n", "fn go() {\n    r#ty$$::make();\n}\n"] {
        assert!(labels(name).is_empty(), "{name}");
    }
}
