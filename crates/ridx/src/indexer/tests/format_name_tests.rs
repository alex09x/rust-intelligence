/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Variables and constants in the strings that macros format, and beside fields and arguments that have their names.

use super::edited_questions_tests::{Edited, BROKEN};
use super::lock_indexer_test;
use serde_json::{json, Value};

const MACROS: &str = "use std::fmt::Write as _;

pub struct User {
    pub name: String,
}

macro_rules! shown {
    ($($arg:tt)*) => { format!($($arg)*) };
}
macro_rules! plain {
    ($text:literal) => { $text.to_string() };
}
macro_rules! tagged {
    ($tag:ident = $value:expr, $($arg:tt)*) => { format!(\"{}={} {}\", stringify!($tag), $value, format!($($arg)*)) };
}
macro_rules! pairs {
    ($($key:ident : $value:expr),*) => { vec![$((stringify!($key), $value.to_string())),*] };
}
macro_rules! assign {
    ($place:ident = $value:expr) => { $place = $value };
}
macro_rules! silent {
    ($($arg:tt)*) => {};
}
macro_rules! opened {
    ($($body:tt)*) => { $($body)* };
}
macro_rules! apart {
    ($($body:tt)*) => { { $($body)* } };
}

";

/// Functions with `«»` around all places of one variable or constant.
const CASES: [&str; 17] = [
    "pub fn mentions(«name»: &str) -> String {\n    format!(\"{«name»} {«name»:?} {«name»:>5} {{name}} {}\", \"{name}\")\n}\n",
    "pub fn counts(«width»: usize, text: &str) -> String {\n    format!(\"{text:«width»$.«width»$} {:>«width»$} {:0«width»$}\", 1, 2)\n}\n",
    "pub fn given(«name»: &str) -> String {\n    format!(\"{name} {name:?} {}\", 2, name = «name».len())\n}\n",
    "pub fn field(«name»: &str) -> User {\n    // It is new.\n    User { name: «name».to_string() }\n}\n",
    "pub fn pattern(user: User) -> usize {\n    let name = 1;\n    let User { name: «other» } = user;\n    «other».len() + name\n}\n",
    "pub fn raw(«r#type»: &str) -> String {\n    format!(r#\"{«type»} \"{«type»:?}\"\"#) + «r#type»\n}\n",
    "pub fn macros(«name»: &str, out: &mut String) {\n    assert!(!«name».is_empty(), \"{«name»}\");\n    write!(out, \"{«name»}\\n{«name»}\").unwrap();\n    assert_eq!(1, 1, \"{«name»}\");\n}\n",
    "pub fn own(«name»: &str) -> String {\n    shown!(\"{} {«name»:?}\", 1) + &tagged!(name = 1, \"{«name»}\") + pairs!(name: «name»)[0].0\n}\n",
    "pub const «LIMIT»: usize = 3;\npub fn limits() -> String {\n    format!(\"é {«LIMIT»} {«LIMIT»:?} {:>«LIMIT»$} {:0«LIMIT»$}\", «LIMIT», 2)\n}\n",
    // A macro that is switched off here takes them elsewhere.
    "pub fn off(«name»: &str) -> usize {\n    silent!(\"{«name»}\", «name»);\n    «name».len()\n}\n",
    // Only the index knows what these macros do.
    "pub fn unformatted(«name»: &str) -> String {\n    plain!(\"{name}\") + «name»\n}\n",
    "pub fn assigned() -> usize {\n    let mut «total» = 1;\n    assign!(«total» = «total» + 1);\n    «total»\n}\n",
    "pub fn hidden(«name»: &str) -> usize {\n    macro_rules! println {\n        ($text:literal) => { $text.len() };\n    }\n    println!(\"{name}\") + «name».len()\n}\n",
    // What a `let` between the braces of a call declares can be seen behind it.
    "pub fn behind(count: usize) -> usize {\n    opened! {\n        let «made» = count + 1;\n        opened! { let kept = «made»; }\n    }\n    «made» * kept\n}\n",
    "pub fn inner(count: usize) -> usize {\n    opened! {\n        let made = count + 1;\n        opened! { let mut «kept» = made; }\n        «kept» += 1;\n    }\n    made * «kept»\n}\n",
    "pub fn shadowed(made: usize) -> usize {\n    opened! {\n        let mut «made» = made + 1;\n        «made» += 1;\n    }\n    «made»\n}\n",
    "pub fn outer(«made»: usize) -> usize {\n    apart! {\n        let made = 1;\n        let _ = made;\n    }\n    «made»\n}\n",
];

/// The text without the marks, and what is between them: the line, the column and the name.
fn marked(text: &str) -> (String, Vec<(u64, u64, String)>) {
    let (mut plain, mut places) = (String::new(), Vec::new());
    for (number, part) in text.split(['«', '»']).enumerate() {
        if number % 2 == 1 {
            let start = plain.rfind('\n').map_or(0, |end| end + 1);
            places.push((plain.matches('\n').count() as u64, plain[start..].encode_utf16().count() as u64, part.to_string()));
        }
        plain.push_str(part);
    }
    (plain, places)
}

impl Edited {
    fn at(&mut self, method: &str, (line, character): (u64, u64), more: Value) -> Value {
        let uri = crate::lsp::protocol::path_to_uri(self.lib.to_str().unwrap());
        let mut params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
        params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.server.send(json!({ "method": format!("textDocument/{method}"), "params": params }))["result"].clone()
    }
}

/// The starts of the ranges in a list, in order.
fn starts<'a>(items: impl IntoIterator<Item = &'a Value>) -> Vec<(u64, u64)> {
    let number = |value: &Value, key: &str| value["range"]["start"][key].as_u64().unwrap();
    let mut starts: Vec<(u64, u64)> = items.into_iter().map(|item| (number(item, "line"), number(item, "character"))).collect();
    starts.sort_unstable();
    starts
}

/// Asks at each marked place of the library, whose text is that of `case`, about all of them.
fn check(e: &mut Edited, case: &str) {
    let (text, places) = marked(case);
    let expected: Vec<(u64, u64)> = places.iter().map(|&(line, character, _)| (line, character)).collect();
    for (line, character, name) in &places {
        let at = (*line, character + if name.starts_with("r#") { 2 } else { 0 });
        let of = format!("{name} in line {}: {}", line + 1, text.lines().nth(*line as usize).unwrap());
        let found = e.at("references", at, json!({ "context": { "includeDeclaration": true } }));
        assert_eq!(starts(found.as_array().unwrap()), expected, "references of {of}");
        let found = e.at("documentHighlight", at, json!({}));
        assert_eq!(starts(found.as_array().unwrap()), expected, "highlights of {of}");
        let range = e.at("prepareRename", at, json!({}));
        assert!(range["range"].is_object(), "prepareRename of {of}: {range}");
        assert_eq!(starts([&range]), [(*line, *character)], "{of}");
        let renamed = e.at("rename", at, json!({ "newName": "other_name" }));
        let edits = renamed["changes"].as_object().unwrap_or_else(|| panic!("{of}: {renamed}")).values().next().unwrap().as_array().unwrap();
        assert_eq!(starts(edits), expected, "rename of {of}");
        assert!(edits.iter().all(|edit| edit["newText"] == "other_name"), "{renamed}");
    }
}

#[test]
fn variables_and_constants_in_format_strings() {
    let _lock = lock_indexer_test();
    let without_marks = |cases: &[&str]| cases.iter().map(|case| marked(case).0).collect::<String>();
    let Some(mut e) = Edited::with("ridx_format_names", &format!("{MACROS}{}", without_marks(&CASES))) else { return };
    let lib = e.lib.clone();
    // While the file is closed, and while it is open.
    for is_open in [false, true] {
        for (number, case) in CASES.iter().enumerate() {
            check(&mut e, &format!("{MACROS}{}{case}{}", without_marks(&CASES[..number]), without_marks(&CASES[number + 1..])));
        }
        if !is_open {
            e.edit(&lib, &format!("{MACROS}{}", without_marks(&CASES)));
        }
    }
    // Each mention has the type of the variable, and so has one that a macro takes by its name.
    for (mark, expected) in [("{nam|e:?}", "name: &str"), ("{text:wid|th$", "width: usize"), ("assign!(tot|al", "let total: usize")] {
        let hover = e.ask("textDocument/hover", &lib, mark, json!({}))["result"]["contents"]["value"].to_string();
        assert!(hover.contains(expected), "{mark}: {hover}");
    }
}

#[test]
fn a_field_keeps_its_name_when_a_variable_is_renamed_from_a_string() {
    let _lock = lock_indexer_test();
    let text = "pub struct Kind {\n    pub r#type: u8,\n}\n\n/// Makes a [`Kind`].\npub fn made(r#type: u8) -> Kind {\n    println!(\"{type}\");\n    Kind { r#type }\n}\n";
    let Some(mut e) = Edited::with("ridx_raw_format_names", text) else { return };
    let lib = e.lib.clone();
    let expected = |text: &str| text.replace("made(r#type", "made(other").replace("{type}", "{other}").replace("{ r#type }", "{ r#type: other }");
    assert_eq!(e.renamed(&lib, "{ty|pe}", "other")[&lib], expected(text));
    let new = format!("// New.\n{}{BROKEN}", text.replace("u8) -> Kind {", "u8) -> Kind { //"));
    e.edit(&lib, &new);
    assert_eq!(e.renamed(&lib, "{ty|pe}", "other")[&lib], expected(&new));
    // The link of a doc comment is still one.
    let definition = e.ask("textDocument/definition", &lib, "[`Ki|nd`]", json!({}))["result"].clone();
    assert_eq!(definition["range"]["start"]["line"], 1, "{definition}");
}

#[test]
fn names_in_format_strings_that_are_not_indexed() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::with("ridx_new_format_names", MACROS) else { return };
    let lib = e.lib.clone();
    for case in CASES[..10].iter().chain(&CASES[13..15]) {
        let text = format!("{MACROS}{case}{BROKEN}");
        e.edit(&lib, &marked(&text).0);
        check(&mut e, &text);
    }
    // What has the name of a variable and is none.
    let text = format!("{MACROS}{}{BROKEN}", [CASES[2], CASES[3], CASES[7]].map(|case| marked(case).0).concat());
    e.edit(&lib, &text);
    for mark in ["{nam|e} {name:?}", "2, nam|e = ", "User { nam|e: ", "tagged!(nam|e = ", "pairs!(nam|e: "] {
        for method in ["definition", "references", "documentHighlight"] {
            let found = e.ask(&format!("textDocument/{method}"), &lib, mark, json!({ "context": { "includeDeclaration": true } }))["result"].to_string();
            assert!(!found.contains("fn given") && matches!(found.as_str(), "null" | "[]") || mark.starts_with("User"), "{mark}: {method} {found}");
        }
        let hover = e.ask("textDocument/hover", &lib, mark, json!({}))["result"].to_string();
        assert!(!hover.contains("name: &str"), "{mark}: {hover}");
    }
}
