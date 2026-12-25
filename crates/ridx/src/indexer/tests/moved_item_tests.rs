/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An item that was cut out and pasted at another place of its file, in text that is not saved, has the calls, the types and the symbols that
//! it had before (issue #179).

use super::lsp_server::place;
use super::open_project::Project;
use super::*;
use serde_json::{json, Value};

const LIB: &str = "pub mod other;

pub fn helper() -> u8 {
    1
}

/// Calls two.
pub fn top(by: u8) -> u8 {
    let one = helper();
    let two = other::far(by);
    one + two
}

pub struct Made;

impl Made {
    pub fn new() -> Self {
        Made
    }

    pub fn run(&self) -> u8 {
        self.half() + top(2)
    }

    fn half(&self) -> u8 {
        helper()
    }
}

pub trait Shape {
    fn area(&self) -> u8;
}

impl Shape for Made {
    fn area(&self) -> u8 {
        self.run()
    }
}

pub fn first() -> u8 {
    top(1) + Made::new().run()
}
";
const OTHER: &str = "pub fn far(by: u8) -> u8 {
    by
}

pub fn second() -> u8 {
    crate::top(3) + crate::Made::new().run()
}

pub fn third(shape: &dyn crate::Shape) -> u8 {
    shape.area()
}
";

/// A part of `LIB`.
const SHAPED: &str = "impl Shape for Made {
    fn area(&self) -> u8 {
        self.run()
    }
}
";

/// The functions of `LIB`, at the places where they are declared, with who calls them and what they call.
const CALLS: [(&str, &str, &str); 6] = [
    ("fn |top(", "first, run, second", "far, helper"),
    ("fn |run(", "area, first, second", "half, top"),
    ("fn |half(", "run", "helper"),
    ("fn |helper(", "half, top", ""),
    ("fn |first(", "", "new, run, top"),
    ("fn |area(&self) -> u8;", "third", ""),
];

/// `LIB` with the part from `start` to `end` at its end.
fn with_moved(start: &str, end: &str) -> String {
    let from = LIB.find(start).unwrap();
    let to = from + LIB[from..].find(end).unwrap() + end.len();
    format!("{}{}\n{}", &LIB[..from], &LIB[to..], &LIB[from..to])
}

struct Asked<'a> {
    project: Project,
    text: &'a str,
}

impl Asked<'_> {
    fn ask(&mut self, method: &str, params: Value) -> Vec<Value> {
        let answer = self.project.server.send(json!({ "method": method, "params": params }))["result"].take();
        answer.as_array().cloned().unwrap_or_default()
    }

    /// The item of the hierarchy `kind` whose name is at `|` in `mark`.
    fn item(&mut self, kind: &str, mark: &str) -> Value {
        let (uri, (line, character)) = (self.project.open("lib.rs", self.text), place(self.text, mark));
        let place = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
        let items = self.ask(&format!("textDocument/prepare{kind}Hierarchy"), place);
        assert_eq!(items.len(), 1, "{mark} in\n{}", self.text);
        self.named(&items[0], &items[0]["selectionRange"]);
        items[0].clone()
    }

    /// The name of `item`, which its document has at `range`.
    fn named(&self, item: &Value, range: &Value) -> String {
        let is_other = item["uri"].as_str().unwrap().ends_with("other.rs");
        let number = |key: &str| range["start"][key].as_u64().unwrap() as usize;
        let line = if is_other { OTHER } else { self.text }.lines().nth(number("line")).unwrap();
        let name = item["name"].as_str().unwrap().rsplit("::").next().unwrap().to_string();
        assert!(line[number("character")..].starts_with(&name), "{name} at {range}, in `{line}` of\n{}", self.text);
        name
    }

    /// The items at the other ends of the calls of `of`, each with its places checked.
    fn calls(&mut self, of: &Value, method: &str, end: &str) -> String {
        let calls = self.ask(&format!("callHierarchy/{method}Calls"), json!({ "item": of }));
        let mut names: Vec<String> = calls.iter().map(|call| self.named(&call[end], &call[end]["selectionRange"])).collect();
        for call in &calls {
            let ranges = call["fromRanges"].as_array().unwrap();
            assert!(!ranges.is_empty(), "{call}");
            let caller = if end == "from" { &call["from"] } else { of };
            let called = if end == "from" { of } else { &call["to"] };
            ranges.iter().for_each(|range| _ = self.named(&json!({ "name": called["name"], "uri": caller["uri"] }), range));
        }
        names.sort();
        names.join(", ")
    }

    fn types(&mut self, of: &Value, method: &str) -> Vec<String> {
        let types = self.ask(&format!("typeHierarchy/{method}"), json!({ "item": of }));
        types.iter().map(|item| self.named(item, &item["selectionRange"])).collect()
    }
}

#[test]
fn a_moved_item_keeps_its_calls_types_and_symbols() {
    let _lock = lock_indexer_test();
    let Some(project) = Project::new(&[("lib.rs", LIB), ("other.rs", OTHER)]) else { return };
    let mut asked = Asked { project, text: LIB };
    let texts = [
        LIB.to_string(),
        with_moved("/// Calls two.", "two\n}\n"),
        with_moved("/// Calls two.", "two\n}\n").replace("one + two", "two + one"),
        with_moved("impl Made {", "helper()\n    }\n}\n"),
        with_moved("pub trait Shape {", "}\n"),
        with_moved(SHAPED, "").replace("self.run()", "self.run() + 0"),
        LIB.replace(SHAPED, "").replace("pub mod other;\n", &format!("pub mod other;\n\n{SHAPED}")),
        // Also when it was edited too.
        with_moved("/// Calls two.", "two\n}\n").replace("top(by: u8)", "top(by: u16)"),
        with_moved("impl Made {", "helper()\n    }\n}\n").replace("impl Made {\n", "impl Made {\n    fn more(&self) {}\n\n"),
        with_moved("pub trait Shape {", "}\n").replace("pub trait Shape {\n", "pub trait Shape {\n    fn more(&self) {}\n"),
        LIB.replace("    fn half(&self) -> u8 {\n        helper()\n    }\n", "").replace("impl Made {\n", "impl Made {\n    fn half(&self) -> u8 {\n        helper()\n    }\n\n"),
    ];
    for text in &texts {
        asked.text = text;
        for (mark, callers, called) in CALLS {
            let item = asked.item("Call", mark);
            assert_eq!((asked.calls(&item, "incoming", "from").as_str(), asked.calls(&item, "outgoing", "to").as_str()), (callers, called), "{mark} in\n{text}");
        }
        let (made, shape) = (asked.item("Type", "struct |Made"), asked.item("Type", "trait |Shape"));
        assert_eq!((asked.types(&made, "supertypes"), asked.types(&shape, "subtypes")), (vec!["Shape".to_string()], vec!["Made".to_string()]), "in\n{text}");
        let (uri, (line, character)) = (asked.project.open("lib.rs", text), place(text, "trait |Shape"));
        let found = asked.ask("textDocument/implementation", json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }));
        let lines: Vec<&str> = found.iter().map(|found| text.lines().nth(found["range"]["start"]["line"].as_u64().unwrap() as usize).unwrap()).collect();
        assert_eq!(lines, ["impl Shape for Made {"], "in\n{text}");
        for name in ["top", "run", "Shape", "Made"] {
            let symbols = asked.ask("workspace/symbol", json!({ "query": name }));
            let symbols = symbols.iter().filter(|symbol| symbol["name"].as_str().unwrap().rsplit("::").next() == Some(name) && symbol["kind"] != 9);
            let places: Vec<String> = symbols.map(|symbol| asked.named(&json!({ "name": name, "uri": symbol["location"]["uri"] }), &symbol["location"]["range"])).collect();
            assert_eq!(places, [name], "in\n{text}");
        }
    }
}
