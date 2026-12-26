/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Names bound by patterns shadow an outer binding of the same name: in Zed, typing into `let v` with linked editing
//! renamed the closure parameter of `|v: u64| v + 1` too, as did rename and highlight, the overlay knowing only `let`
//! and fn parameters.

use crate::overlay::DocumentOverlay;

/// The 1-based `(line, col)` of each occurrence that resolves to the binding at `line:col` of `code`.
fn linked(code: &str, line: u32, col: u32) -> Vec<(u32, u32)> {
    let ov = DocumentOverlay::new("file:///t.rs", "/t.rs", 1, code.to_string());
    let mut out: Vec<(u32, u32)> = ov.find_local_binding_references(line, col).into_iter().map(|(l, c, _, _)| (l, c)).collect();
    out.sort();
    out
}

#[test]
fn test_closure_parameter_shadows_the_outer_binding() {
    let code = "fn shadow(n: u64) -> u64 {\n    let v = n + 1;\n    let v = v * 2;\n    let f = |v: u64| v + 1;\n    f(v) + n\n}\n";
    assert_eq!(linked(code, 2, 9), vec![(2, 9), (3, 13)], "the first `v`");
    assert_eq!(linked(code, 3, 9), vec![(3, 9), (5, 7)], "the second `v`, not the closure's");
    assert_eq!(linked(code, 4, 14), vec![(4, 14), (4, 22)], "the closure parameter");
    let block = "fn f(x: u8) {\n    let g = move |x| {\n        let y = x;\n        y\n    };\n    g(x);\n}\n";
    assert_eq!(linked(block, 1, 6), vec![(1, 6), (6, 7)]);
    assert_eq!(linked(block, 2, 19), vec![(2, 19), (3, 17)]);
    assert_eq!(linked("fn f(a: bool, b: bool) -> bool {\n    a || b\n}\n", 2, 5), vec![(1, 6), (2, 5)], "`||` is no closure");
}

/// The 1-based `(line, col)` of `nth` (0-based) occurrence of the word `w` in `code`.
fn at(code: &str, w: &str, nth: usize) -> (u32, u32) {
    let p = code
        .match_indices(w)
        .filter(|(p, _)| !code[..*p].ends_with(|c: char| c.is_alphanumeric() || c == '_') && !code[p + w.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_'))
        .nth(nth)
        .unwrap()
        .0;
    let line = code[..p].matches('\n').count() as u32 + 1;
    let col = (p - code[..p].rfind('\n').map_or(0, |i| i + 1)) as u32 + 1;
    (line, col)
}

fn linked_word(code: &str, w: &str, nth: usize) -> Vec<(u32, u32)> {
    let (l, c) = at(code, w, nth);
    linked(code, l, c)
}

fn occurrences(code: &str, w: &str, which: &[usize]) -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = which.iter().map(|&n| at(code, w, n)).collect();
    v.sort();
    v
}

#[test]
fn test_closures_after_comments_and_references_and_no_or_pattern_pipe() {
    let code = "fn f(v: u8) -> u8 {\n    let g = /* c */ |v: u8| v + 1;\n    let h = &|v: u8| v;\n    let k = async |v: u8| v;\n    let r = match Some(v) {\n        | Some(v) => { let a = 1; v + a }\n        | None => v,\n    };\n    g(v) + h(v) + r\n}\n";
    // Occurrences of `v`: 0 param, 1-2 g, 3-4 h, 5-6 k, 7 scrutinee, 8-9 arm, 10 None arm, 11-12 calls.
    assert_eq!(linked_word(code, "v", 0), occurrences(code, "v", &[0, 7, 10, 11, 12]), "the parameter: closures and the arm shadow it");
    assert_eq!(linked_word(code, "v", 1), occurrences(code, "v", &[1, 2]), "after a block comment");
    assert_eq!(linked_word(code, "v", 3), occurrences(code, "v", &[3, 4]), "after `&`");
    assert_eq!(linked_word(code, "v", 5), occurrences(code, "v", &[5, 6]), "after `async`");
    assert_eq!(linked_word(code, "v", 8), occurrences(code, "v", &[8, 9]), "a leading `|` of an arm is no closure");
}

#[test]
fn test_header_blocks_block_arms_or_patterns_let_chains_and_raw_names() {
    let header = "fn f(x: u8, xs: &[u8]) {\n    for x in unsafe { xs } {\n        let _ = x;\n    }\n    if let Some(x) = { Some(x) } {\n        let _ = x;\n    }\n}\n";
    assert_eq!(linked_word(header, "x", 1), occurrences(header, "x", &[1, 2]), "the loop body after an `unsafe` block");
    assert_eq!(linked_word(header, "x", 3), occurrences(header, "x", &[3, 5]), "the body after a block scrutinee");
    let arms = "fn f(v: Option<u8>, c: bool) -> u8 {\n    match v {\n        Some(v) => if c { v } else { 0 }\n        None => v.map_or(0, |w| w),\n    }\n}\n";
    // Occurrences of `v`: 0 param, 1 scrutinee, 2 `Some(v)`, 3 its use, 4 the `None` arm's.
    assert_eq!(linked_word(arms, "v", 2), occurrences(arms, "v", &[2, 3]), "a comma-less `if` arm ends at its closing brace");
    assert_eq!(linked_word(arms, "v", 0), occurrences(arms, "v", &[0, 1, 4]), "`v` of the next arm is the parameter");
    let or = "fn f(r: Result<u8, u8>) -> u8 {\n    match r {\n        Ok(v) | Err(v) => v,\n    }\n}\n";
    let all = occurrences(or, "v", &[0, 1, 2]);
    assert_eq!(linked_word(or, "v", 0), all, "both branches bind one `v`");
    assert_eq!(linked_word(or, "v", 1), all);
    let chain = "fn f(v: Option<u8>) -> u8 {\n    if let Some(v) = v && v > 0 {\n        return v;\n    }\n    0\n}\n";
    assert_eq!(linked_word(chain, "v", 1), occurrences(chain, "v", &[1, 3, 4]), "seen after `&&` of the let chain");
    let raw = "fn f(pair: (u8, u8)) -> u8 {\n    let (r#type, v) = pair;\n    r#type + v\n}\n";
    assert_eq!(linked_word(raw, "r#type", 0), occurrences(raw, "r#type", &[0, 1]));
}

#[test]
fn test_for_if_let_match_and_destructuring_bind_their_names() {
    let code = "fn f(v: Option<u8>, xs: &[u8]) -> u8 {\n    for v in xs {\n        let _ = v;\n    }\n    if let Some(v) = v {\n        return v;\n    }\n    match v {\n        Some(v) if v > 1 => v,\n        _ => 0,\n    };\n    let (a, v) = (1, v);\n    a + v.unwrap_or(0)\n}\n";
    assert_eq!(linked(code, 1, 6), vec![(1, 6), (5, 22), (8, 11), (12, 22)], "the parameter: the scrutinees and initializers only");
    assert_eq!(linked(code, 2, 9), vec![(2, 9), (3, 17)], "the loop variable");
    assert_eq!(linked(code, 5, 17), vec![(5, 17), (6, 16)], "the `if let` binding");
    assert_eq!(linked(code, 9, 14), vec![(9, 14), (9, 20), (9, 29)], "the arm binding, in its guard and expression");
    assert_eq!(linked(code, 12, 13), vec![(12, 13), (13, 9)], "the destructured `v`");
    assert_eq!(linked(code, 12, 10), vec![(12, 10), (13, 5)]);
}

#[test]
fn test_header_blocks_with_else_chains_and_operators() {
    let code = "fn f(x: Vec<u8>, c: bool, v: Option<u8>, other: u8) -> u8 {\n    for x in if c { x.clone() } else { vec![] } {\n        let _ = x;\n    }\n    if let Some(v) = { v } && v > 0 {\n        return v;\n    }\n    match v {\n        Some(v) => { v } + other,\n        None => other,\n    }\n}\n";
    // `x`: 0 param, 1 loop binding, 2 `x.clone()` (the param), 3 the body's.
    assert_eq!(linked_word(code, "x", 1), occurrences(code, "x", &[1, 3]), "the loop body after `if .. else ..`");
    // `v`: 0 param, 1 `Some(v)` of the if let, 2 `{ v }` (the param), 3 after `&&`, 4 `return v`.
    assert_eq!(linked_word(code, "v", 1), occurrences(code, "v", &[1, 3, 4]), "the body after a block scrutinee and a let chain");
    // `other`: 0 param, 1 the arm `{ v } + other`, 2 the `None` arm's: no false binding from `+ other`.
    assert_eq!(linked_word(code, "other", 0), occurrences(code, "other", &[0, 1, 2]));
}

#[test]
fn test_an_attribute_in_a_pattern_binds_nothing() {
    let code = "fn f(v: Kind, unix: u8) -> u8 {\n    match v {\n        #[cfg(unix)]\n        Kind::Pipe { #[cfg(unix)] v } => v,\n        #[cfg(not(unix))]\n        Kind::File(v) => v + unix,\n    }\n}\n";
    // Occurrences of `v`: 0 param, 1 scrutinee, 2-3 the first arm, 4-5 the second one.
    assert_eq!(linked_word(code, "v", 2), occurrences(code, "v", &[2, 3]));
    assert_eq!(linked_word(code, "v", 4), occurrences(code, "v", &[4, 5]));
    // `unix`: 0 param, 1-3 flags, 4 its use.
    assert_eq!(linked_word(code, "unix", 0), occurrences(code, "unix", &[0, 4]));
}

/// A comment that ends with a dot, or a range, before `match` is no member of something.
#[test]
fn test_the_arms_of_a_match_behind_a_dot() {
    for before in ["", "// Then.\n    ", "/* Then. */ ", "0..", "0.. // Then.\n    "] {
        let code = format!("fn f(x: Option<u8>) {{\n    {before}match x {{\n        Some(v) => v,\n        None => 0,\n    }};\n}}\n");
        assert_eq!(linked_word(&code, "v", 0), occurrences(&code, "v", &[0, 1]), "{code}");
    }
}

/// What a header binds is seen in its body, whatever blocks its expression has and whatever comes behind the body.
#[test]
fn test_the_body_of_a_header() {
    for header in [
        "if let Some(v) = o",
        "if let Some(v) = &mut o",
        "if let Some(v) = o.first()?",
        "if let Some(v) = o[0]",
        "if let Some(v) = f(|x| { x })",
        "if let Some(v) = if c { a } else if d { b } else { e }",
        "if let Some(v) = match c { true => a, _ => { b } }",
        "if let Some(v) = match c { true => a, _ => b }.first()",
        "if let Some(v) = unsafe { a }",
        "if let Some(v) = { a }",
        "if let Some(v) = &{ a }",
        "if let Some(v) = f::<{ 1 }>()",
        "if let Some(v) = None::<Vec<u8>>",
        "if let Some(v) = <Vec<u8> as Of<u8>>::NONE",
        "if let Some(v) = o && 1 >= { 1 }",
        "if let Some(v) = o && a > { 1 }",
        "if let Some(v) = o && a < b && 2 < { 1 }",
        "if let Some(v) = if if c { true } else { false } { a } else { b }",
        "if let Some(v) = m! { a }",
        "if let Some(v) = r#match",
        "if let Some(v) = o /* { */ // {\n       ",
        "if let Some(v) = o && c",
        "while let Some(v) = o.next()",
        "for v in 0..",
        "for v in 0..=9",
        "for v in o.iter()",
        "for v in loop { break a }",
        "match o { a => a, _ => b }; if let Some(v) = o",
    ] {
        for behind in ["", " else { 0 };", " else if c { 0 } else { v2 };", "\n    { 1 }", "\n    .max(1);", "\n    && c;"] {
            let code = format!("fn f() {{\n    {header} {{\n        v + 1\n    }}{behind}\n    (v)\n}}\n");
            assert_eq!(linked_word(&code, "v", 0), occurrences(&code, "v", &[0, 1]), "{code}");
        }
    }
    let code = "fn f() {\n    let a = match { v } { Some(v) => v, _ => 0 } + match if c { v } else { w } { v => v };\n}\n";
    assert_eq!(linked_word(code, "v", 1), occurrences(code, "v", &[1, 2]));
    assert_eq!(linked_word(code, "v", 4), occurrences(code, "v", &[4, 5]));
}

/// The parameters of a function are those with a type: not what stands behind a comma in the type of another one, and also those behind a
/// closed bracket.
#[test]
fn test_the_parameters_of_a_function() {
    let code = "fn f<G, F: Fn(u8) -> u8>(#[cfg(unix)] graph: G, each: &dyn Fn(G, G::Edge) -> u8, (left, right): (u8, u8), last: F) -> G {
    each(graph, left); last(right)
}
";
    assert_eq!(linked_word(code, "graph", 0), occurrences(code, "graph", &[0, 1]));
    assert_eq!(linked_word(code, "each", 0), occurrences(code, "each", &[0, 1]));
    assert_eq!(linked_word(code, "left", 0), occurrences(code, "left", &[0, 1]));
    assert_eq!(linked_word(code, "right", 1), occurrences(code, "right", &[0, 1]));
    assert_eq!(linked_word(code, "last", 0), occurrences(code, "last", &[0, 1]));
    for number in 0..code.matches('G').count() {
        assert!(linked_word(code, "G", number).is_empty(), "{number}");
    }
    assert!(linked_word(code, "unix", 0).is_empty());

    // Whatever they are called, and with comments between them.
    let code = "fn f(self: Box<Self>, Msg: u8, /* first, second */ actual: u8, // The last, or not.
    mut Top: u8) {
    self.go(Msg, actual, Top, first, second, or)
}
";
    for name in ["self", "Msg", "actual", "Top"] {
        assert_eq!(linked_word(code, name, 0), occurrences(code, name, &[0, 1]), "{name}");
    }
    for name in ["first", "second", "or"] {
        assert!(linked_word(code, name, 1).is_empty(), "{name}");
    }
}
