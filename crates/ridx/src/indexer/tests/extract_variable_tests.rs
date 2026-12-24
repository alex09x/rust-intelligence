/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `Extract variable` over a real index: what is written for a selected expression, all of it compiled, and where nothing is offered.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::editing::tests::code_action_assists_tests::assert_rustc_compiles;
use ridx_test_support::apply_text_edits;
use serde_json::json;

const TYPES: &str = r#"#![allow(dead_code)]
#[derive(PartialEq)]
pub struct Name {
    pub letters: u8,
}
impl Name {
    pub fn new(letters: u8) -> Self {
        Name { letters }
    }
    pub fn size(&self) -> usize {
        self.letters as usize
    }
    pub fn first(&self) -> &u8 {
        &self.letters
    }
    pub fn grow(&mut self, by: usize) -> usize {
        self.letters += by as u8;
        by
    }
    pub fn hold(&self) -> Held<'_> {
        Held(self)
    }
}
pub struct Held<'a>(pub &'a Name);
impl Held<'_> {
    pub fn size(&self) -> usize {
        self.0.size()
    }
}
pub struct Pack {
    pub count: usize,
    pub name: Name,
}
pub struct Pair {
    pub one: Name,
    pub other: Name,
    pub count: usize,
}
impl Pair {
    pub fn total(&self) -> usize {
        self.count
    }
}
pub struct Raw {
    pub r#type: usize,
}
pub struct Counter(std::cell::Cell<usize>);
impl Counter {
    pub fn add(&self) {
        self.0.set(self.0.get() + 1);
    }
    pub fn count(&self) -> usize {
        self.0.get()
    }
    pub fn next() -> usize {
        1
    }
}
pub enum Perhaps<T> {
    Found(T),
    Missing,
}
pub fn call() -> usize {
    1
}
pub fn sum(a: usize, b: usize) -> usize {
    a + b
}
pub fn look(name: &Name) -> usize {
    name.size()
}
pub fn read(letter: &u8) -> usize {
    *letter as usize
}
pub fn count(all: Perhaps<&[u8]>) -> usize {
    matches!(all, Perhaps::Found(_)) as usize
}
"#;

/// Functions with the selection between `«` and `»`, and what of them is changed: the text between the braces.
const EXTRACTED: &[(&str, &str)] = &[
    // The `let` goes in front of the statement, whatever the expression is part of.
    ("fn f(name: &Name) -> Pack { Pack { count: «name.size()» + 1, name: Name::new(1) } }", "let size = name.size(); Pack { count: size + 1, name: Name::new(1) }"),
    ("fn f() -> Pack { Pack { count: 1, name: « Name::new(2) » } }", "let name = Name::new(2); Pack { count: 1, name  }"),
    ("fn f(name: &Name) -> usize { let a = 1; sum(a, «name.size()») }", "let a = 1; let size = name.size(); sum(a, size)"),
    ("fn f(name: &Name) { if «name.size()» > 1 { call(); } }", "let size = name.size(); if size > 1 { call(); }"),
    ("fn f(name: &Name) -> bool { «name.size()» > 1 && call() > 1 }", "let size = name.size(); size > 1 && call() > 1"),
    ("fn f(a: usize, b: usize) -> usize { «(a + b)» * 2 }", "let extracted = a + b; extracted * 2"),
    ("fn f(name: &mut Name) { «name.grow(1)»; }", "let grow = name.grow(1);"),
    ("fn f(name: &Name) -> usize { return«(name.size())»; }", "let size = name.size(); return size;"),
    ("fn f(size: usize, name: &Name) -> usize { size + «name.size()» }", "let size1 = name.size(); size + size1"),
    ("fn f(raw: Raw) -> Raw { Raw { r#type: «raw.r#type» } }", "let r#type = raw.r#type; Raw { r#type }"),
    ("fn f(raw: Raw, r#type: usize) -> usize { r#type + «raw.r#type» }", "let type1 = raw.r#type; r#type + type1"),
    ("fn f() -> usize { let f = 1; f + («|| 2»)() }", ""),
    // A method that takes `&self` is taken to read.
    ("fn f(name: &Name) -> usize { sum(call(), «name.size()») }", "let size = name.size(); sum(call(), size)"),
    ("fn f(name: &Name) -> usize { sum(name.size(), «call()») }", "let call1 = call(); sum(name.size(), call1)"),
    // A place is borrowed as it is used.
    ("fn f(pair: &Pair) -> usize { «pair.one».size() }", "let one = &pair.one; one.size()"),
    ("fn f(pair: &Pair) -> u8 { «pair.one».letters }", "let one = &pair.one; one.letters"),
    ("fn f(pair: &mut Pair) { «pair.one».letters = 1; }", "let one = &mut pair.one; one.letters = 1;"),
    ("fn f(pair: &mut Pair) { «pair.one».grow(pair.other.size()); }", "let one = &mut pair.one; one.grow(pair.other.size());"),
    ("fn f(pair: &Pair) -> usize { look(«&pair.one») }", "let one = &pair.one; look(one)"),
    ("fn f(pair: &Pair) -> usize { «pair.count» + 1 }", "let count = pair.count; count + 1"),
    ("fn f(pair: Pair) -> Name { «pair.one» }", "let one = pair.one; one"),
    ("fn f(names: &[Name; 2]) -> usize { «names[1]».size() }", "let name = &names[1]; name.size()"),
    ("fn f() -> usize { let n = «Name::new(1)».grow(1); n }", "let mut name = Name::new(1); let n = name.grow(1); n"),
    ("fn f() -> usize { let n = «Name::new(1)».hold().size(); n }", "let name = Name::new(1); let n = name.hold().size(); n"),
    ("fn f(name: &Name) -> Perhaps<&Name> { «Perhaps::Found(name)» }", "let perhaps = Perhaps::Found(name); perhaps"),
    // Arguments of the standard library's macros.
    ("fn f(name: &Name) { println!(\"{} {n}\", 1, n = «name.size()»); }", "let size = name.size(); println!(\"{} {n}\", 1, n = size);"),
    ("fn f(pair: &Pair) { assert!(«pair.one».size() == 3); }", "let one = &pair.one; assert!(one.size() == 3);"),
    ("fn f(name: &Name) -> Vec<usize> { vec![«name.size()», 2] }", "let size = name.size(); vec![size, 2]"),
];

const NOT_OFFERED: &[&str] = &[
    // No expression, or none with a value of its own.
    "fn f(a: usize, b: usize) -> usize { sum(«a, b») }",
    "fn f(a: usize, b: usize) -> usize { «a» + b }",
    "fn f(a: usize, b: usize, c: usize) -> usize { a + «b + c» }",
    "fn f(a: usize) -> usize { match a { «1» => 2, _ => 3 } }",
    "fn f(a: «usize») -> usize { a }",
    "fn f(name: &Name) -> usize { name.«size()» }",
    "fn f(a: usize) -> usize { «return a» }",
    "fn f(letters: u8) -> Name { Name { «letters» } }",
    "fn f() { «println!(\"\")»; }",
    // Known when the program is compiled.
    "fn f() -> [u8; «1 + 2»] { [0; 3] }",
    "fn f() -> [u8; 3] { [0; «1 + 2»] }",
    "const F: usize = «1 + 2» * 3;",
    // Computed at another time, or another number of times.
    "fn f(name: &Name) -> bool { call() > 1 && «name.size()» > 1 }",
    "fn f(name: &Name) { while «name.size()» > 1 { call(); } }",
    "fn f(name: &Name) { if call() > 1 { } else if «name.size()» > 1 { } }",
    "fn f(name: &Name, a: usize) -> usize { match a { n if n > «name.size()» => 1, _ => 2 } }",
    "fn f() -> usize { sum(call(), «call()») }",
    "fn f(name: &mut Name) -> usize { sum(name.grow(1), «name.size()») }",
    "fn f(one: &Counter) -> usize { sum({ one.add(); 1 }, «one.count()») }",
    "fn f(one: &Counter) -> usize { sum(call(), «Counter::next()») }",
    "fn f(name: &Name) { assert!(call() > 1, \"{}\", «name.size()»); }",
    "fn f(name: &Name) { debug_assert!(«name.size()» > 1); }",
    "fn f(name: &Name) { #[cfg(test)] look(&Name::new(«name.size()» as u8)); }",
    // Would not compile.
    "fn f(pair: &Pair) -> usize { look(&«pair.one») }",
    "fn f(pair: &Pair, name: &Name) -> bool { «pair.one» == *name }",
    "fn f(pair: &mut Pair) { «pair.count» = 1; }",
    "fn f(pair: &mut Pair) { «pair.one».grow(pair.total()); }",
    "fn f() -> usize { read(«Name::new(1).first()») }",
    "fn f() -> usize { let two = [1, 2]; count(«Perhaps::Found(&two)») }",
    "fn f(names: Vec<Name>) -> Vec<usize> { names.iter().map(«|name| name.size()»).collect() }",
];

#[test]
fn a_selected_expression_gets_a_name_where_the_result_compiles() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_extract_variable");
    let (root, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&root, "Cargo.toml", "[package]\nname = \"names\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&root, "src/lib.rs", TYPES);
    try_run_indexing(index_opts(&root, &cas, &driver)).expect("index");
    let (mut server, file) = (Server::start(&root), root.join("src/lib.rs"));

    // The text `code` typed behind the types, with the selected expression extracted.
    let mut extract = |code: &str| {
        let marked = format!("{TYPES}{code}\n");
        let text = marked.replace(['«', '»'], "");
        let place = |at: usize| {
            let before = marked[..at].replace('«', "");
            json!({ "line": before.matches('\n').count(), "character": before.rsplit('\n').next().unwrap().len() })
        };
        let range = json!({ "start": place(marked.find('«').unwrap()), "end": place(marked.find('»').unwrap()) });
        let uri = server.open_with(&file, &text);
        let actions = server.send(json!({ "method": "textDocument/codeAction", "params": { "textDocument": { "uri": uri }, "range": range, "context": { "diagnostics": [] } } }));
        let action = actions["result"].as_array()?.iter().find(|a| a["title"] == "Extract variable")?.clone();
        Some(apply_text_edits(&text, action["edit"]["changes"][uri.as_str()].as_array().unwrap())[TYPES.len()..].to_string())
    };

    let mut all = TYPES.to_string();
    for (i, (code, body)) in EXTRACTED.iter().enumerate() {
        let got = extract(code);
        if body.is_empty() {
            assert_eq!(got, None, "{code}");
            continue;
        }
        let head = code[..code.find('{').unwrap()].to_string();
        assert_eq!(got.as_deref(), Some(format!("{head}{{ {body} }}\n").as_str()), "{code}");
        all.push_str(&format!("mod case{i} {{\n    use super::*;\n    pub {}}}\n", got.unwrap()));
    }
    for (what, code, expected) in [
        (
            "a match arm",
            "fn arm(name: Perhaps<Name>) -> usize {\n    match name {\n        Perhaps::Found(name) => «name.size()» + 1,\n        Perhaps::Missing => 0,\n    }\n}\n",
            "fn arm(name: Perhaps<Name>) -> usize {\n    match name {\n        Perhaps::Found(name) => {\n            let size = name.size();\n            size + 1\n        },\n        Perhaps::Missing => 0,\n    }\n}\n",
        ),
        (
            "a closure of several lines",
            "fn closure() -> usize {\n    let add = |name: &Name| sum(\n        «name.size()»,\n        1,\n    );\n    add(&Name::new(1))\n}\n",
            "fn closure() -> usize {\n    let add = |name: &Name| {\n        let size = name.size();\n        sum(\n            size,\n            1,\n        )\n    };\n    add(&Name::new(1))\n}\n",
        ),
        (
            "a value of several lines",
            "fn value(name: &Name) -> usize {\n    // What it is.\n    sum(\n        1,\n        «sum(\n            name.size(),\n            2,\n        )»,\n    )\n}\n",
            "fn value(name: &Name) -> usize {\n    // What it is.\n    let sum1 = sum(\n        name.size(),\n        2,\n    );\n    sum(\n        1,\n        sum1,\n    )\n}\n",
        ),
    ] {
        let got = extract(code).unwrap_or_else(|| panic!("{what}: not offered"));
        assert_eq!(got, format!("{expected}\n"), "{what}");
        all.push_str(&got);
    }
    assert_rustc_compiles(&all, "Extract variable");
    for code in NOT_OFFERED {
        assert_eq!(extract(code), None, "{code}");
    }
}
