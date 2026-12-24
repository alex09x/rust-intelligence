/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

/// The receiver of the name typed at `¦`: the operators before it in brackets, its text, and what else is known of it.
fn told(text: &str) -> String {
    let name = text[..text.find('¦').unwrap()].trim_end_matches(is_ident).len();
    let plain = text.replace('¦', "");
    let Some(found) = receiver_of(&plain, name) else { return "none".to_string() };
    let notes = [(found.is_literal, " literal"), (found.has_comment, " comment")];
    let place = match found.place {
        Place::Statement => " statement",
        Place::Body => " body",
        Place::Condition => " condition",
        Place::Other => "",
    };
    let notes: String = notes.iter().filter(|(on, _)| *on).map(|(_, note)| *note).chain([place]).collect();
    let operators = &plain[found.from..found.range.start];
    format!("{}{}{notes}", if operators.is_empty() { String::new() } else { format!("[{operators}]") }, &plain[found.range])
}

fn in_body(body: &str) -> String {
    told(&format!("struct S;\n\nimpl S {{\n    fn other() {{ 1.max(2) }}\n\n    fn body(&self) {{\n        {body}\n    }}\n}}\n"))
}

#[test]
fn a_receiver_is_an_expression() {
    for (body, expected) in [
        ("let a = One { x: 1 }.¦;", "One { x: 1 } literal"),
        ("let a = tools::One { x: 1, ..b }.¦", "tools::One { x: 1, ..b } literal"),
        ("Of::<u8> { x: 1 }.y.¦;", "Of::<u8> { x: 1 }.y literal statement"),
        ("match value { 0 => 1, _ => 2 }.¦", "match value { 0 => 1, _ => 2 } statement"),
        ("let a = if v == 1 { 1 } else { 2 }.¦;", "if v == 1 { 1 } else { 2 }"),
        ("unsafe { 1 }.¦", "unsafe { 1 } statement"),
        ("let a = Vec::<u8>::new().¦;", "Vec::<u8>::new()"),
        ("let a = \"a.b { c }\".¦;", "\"a.b { c }\""),
        ("let a = r#type.r#gen.¦;", "r#type.r#gen"),
        ("let a = f(\"(\")?[0].await.¦;", "f(\"(\")?[0].await"),
        ("let a = (One { x: 1 }).¦;", "(One { x: 1 })"),
        ("if let Some(x) = o.¦ {}", "o"),
        ("let a = 1.¦;", "1"),
        ("let a = b..c.¦;", "c"),
        ("let a = b + c.¦ + d;", "c"),
        ("return o.¦", "o"),
    ] {
        assert_eq!(in_body(body), expected, "{body}");
    }
    assert_eq!(["0..¦;", ".¦;", "¦;", "a ¦;"].map(in_body), ["none"; 4]);
    // The code goes on behind the dot, or the text ends.
    assert_eq!(["let a = o.¦\n        let b = 1;", "let a = o.¦\n        next(1);", "let a = o.¦.next();", "let a = o.unsafe¦;"].map(in_body), ["o"; 4]);
    assert_eq!(in_body("let a = b[c as usize.¦];"), "none");
    assert_eq!(told("fn f() { g(One { x: 1 }.¦"), "One { x: 1 } literal");
    assert_eq!(told("const A: u8 = tools::One { x: 1 }.¦;"), "tools::One { x: 1 } literal");
}

#[test]
fn the_operators_and_the_place_of_a_receiver_are_known() {
    for (body, expected) in [
        ("&o.¦", "[&]o statement"),
        ("f(&mut *o.¦)", "[&mut *]o"),
        ("!!o.¦;", "[!!]o statement"),
        ("-n.¦", "n"),
        ("f(&-n.¦)", "n"),
        ("a * o.¦", "o"),
        // What follows is what the `&` is of.
        ("&o.¦.map(f)", "o"),
        ("f(|v| v.¦)", "v body"),
        ("f(|v| { v.¦ })", "v statement"),
        ("match o { Some(v) => &v.¦, _ => 1 }", "[&]v body"),
        ("match o { Some(v) if v.¦ => &v, _ => 1 }", "v condition"),
        ("while a && !o.¦ {}", "[!]o condition"),
        ("if a == o.¦ {}", "o"),
    ] {
        assert_eq!(in_body(body), expected, "{body}");
    }
}

#[test]
fn a_receiver_may_start_on_a_line_above() {
    assert_eq!(in_body("let a = &o\n            .map(|v| v + 1)\n            .¦;"), "[&]o\n            .map(|v| v + 1)");
    assert_eq!(in_body("let a = One {\n            x: 1,\n        }\n        .¦;"), "One {\n            x: 1,\n        } literal");
    assert_eq!(in_body("let a = o\n            // why\n            .¦;"), "o comment");
    assert_eq!(in_body("let a = o.\n            ¦;"), "o");
    // The lines of a string would get another indentation.
    assert_eq!(in_body("let a = f(\"\n        one\n        two\").¦;"), "f(\"\n        one\n        two\")");
    assert_eq!(in_body("let a = f(\"\n        one\n    two\").¦;"), "none");
}

#[test]
fn a_receiver_in_a_macro_is_read_as_an_argument() {
    for (body, expected) in [
        ("println!(\"{}\", One { x: 1 }.¦);", "One { x: 1 } literal"),
        ("let a = vec![One { x: 1 }.¦, One { x: 2 }];", "One { x: 1 } literal"),
        ("let a = vec![0; o.len().¦];", "o.len()"),
        ("let a = vec![format!(\"{}\", &One { x: 1 }.¦)];", "[&]One { x: 1 } literal"),
        ("select! { v = rx.recv() => unsafe { v }.¦, else => {} }", "unsafe { v }"),
        ("stream! { let a = 1; yield match a { _ => 1 }.¦; }", "match a { _ => 1 }"),
        ("let a = vec![1].¦;", "vec![1]"),
        ("spawn! { async { o.¦; } }", "o statement"),
        ("spawn!(|v| v.¦);", "v body"),
    ] {
        assert_eq!(in_body(body), expected, "{body}");
    }
    // This one has a syntax of its own.
    let own = |code: &str| told(&format!("lazy_static! {{\n    static ref A: One = {code};\n}}\n"));
    assert_eq!(own("tools::One { x: 1 }.¦"), "tools::One { x: 1 } literal");
    assert_eq!(own("One { x: 1 }.y(2).¦"), "One { x: 1 }.y(2) literal");
    assert_eq!(["unsafe { 1 }.¦", "match b { _ => 1 }.¦", "if a == b { 1 }.¦", "{ 1 }.¦", "Vec::<u8>::new().¦"].map(own), ["none"; 5]);
    assert_eq!(told("macro_rules! m {\n    ($a:expr) => { $a.b().¦ };\n}\n"), "$a.b()");
}

#[test]
fn a_receiver_with_a_call_behind_a_member_is_a_chain() {
    for (body, expected, is_chained) in [
        ("assert!(bytes::regex!(\"foo\")¦.is_match(b\"foo\"));", "bytes::regex!(\"foo\")", false),
        ("Builder::new().cfg.items¦.is_match(1);", "Builder::new().cfg.items", false),
        ("a.b(c)¦.is_match(1);", "a.b(c)", true),
        ("let y = self.cfg.get(k)?.value()¦.is_match(1);", "self.cfg.get(k)?.value()", true),
        ("let y = self.cfg?¦.is_match(1);", "self.cfg?", true),
        ("let y = cfg?¦.is_match(1);", "cfg?", false),
        ("let f = add::<i32>.into_function_mut()¦.with_overload(g);", "add::<i32>.into_function_mut()", true),
        ("Vec::<u8>::new()¦.is_empty();", "Vec::<u8>::new()", false),
        ("for i in 0..n¦.len() {}", "n", false),
        ("module::LIMIT // the most\n        ¦.size();", "module::LIMIT", false),
        ("Which::Third { size: f() }¦.size();", "Which::Third { size: f() }", false),
    ] {
        let text = format!("fn f() {{\n    {body}\n}}\n");
        let dot = text.find('¦').unwrap();
        let found = before_dot(&text.replace('¦', ""), dot).map(|found| (text[found.range].to_string(), found.is_chained));
        assert_eq!(found, Some((expected.to_string(), is_chained)), "{body}");
    }
}

#[test]
fn a_receiver_is_read_from_the_characters_of_a_line() {
    let read = |line: &str| on_line(line, line.len() - 1).map(|found| line[found.range].to_string());
    for (line, expected) in [
        ("    a.b().c[0].", "a.b().c[0]"),
        ("    x?.", "x?"),
        ("    vec![1, 2].", "vec![1, 2]"),
        ("    Foo::bar(1).", "Foo::bar(1)"),
        ("    \"абв\".", "\"абв\""),
        ("    r#gen::Of{ x: 1 }.", "r#gen::Of{ x: 1 }"),
        ("    Self { x: 1 }.", "Self { x: 1 }"),
    ] {
        assert_eq!(read(line).as_deref(), Some(expected), "{line}");
    }
    assert_eq!(["    unsafe { 1 }.", "    match value { _ => 1 }.", "    for x in self { }.", "    else { 1 }."].map(read), [None, None, None, None]);
}
