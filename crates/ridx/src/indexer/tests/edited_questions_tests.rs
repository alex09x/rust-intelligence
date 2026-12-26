/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Questions about files that have another text than the one that was indexed: edited in the editor, or changed on disk. The places in
//! the answers are those of now, and what is new uses the names too.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) const LIB: &str = "pub mod shapes;
use shapes::{area, Grows, Shape};

pub struct Config {
    pub size: u8,
}

impl Config {
    pub fn grow(&self) -> u8 {
        self.size + limit()
    }
}

pub fn limit() -> u8 {
    3
}

pub fn first(config: &Config) -> u8 {
    config.grow() + limit()
}

pub fn second(shape: &Shape) -> u8 {
    area(shape) + shape.by()
}
";
pub(super) const SHAPES: &str = "pub struct Shape {
    pub side: u8,
}

pub trait Grows {
    fn by(&self) -> u8;
}

impl Grows for Shape {
    fn by(&self) -> u8 {
        self.side
    }
}

pub fn area(shape: &Shape) -> u8 {
    shape.side * crate::limit()
}
";
/// Uses of what is there in new code, and other things of the same names.
const ADDED: &str = "pub fn added(config: &Config, shape: &Shape) -> u8 {
    let size = config.grow();
    let whole = Config { size };
    let Config { size: taken } = whole;
    let text = \"limit\"; // limit
    limit() + taken + area(shape) + text.len() as u8
}

pub fn other(limit: u8) -> u8 {
    let area = limit;
    area
}

";
/// No text that ends so can be indexed.
pub(super) const BROKEN: &str = "\npub fn broken() {\n";

/// The lines of `text`, the file `name`, that have `mark`.
pub(super) fn lines_with(text: &str, name: &str, mark: &str) -> Vec<String> {
    text.lines().enumerate().filter(|(_, line)| line.contains(mark)).map(|(at, _)| format!("{name}:{}", at + 1)).collect()
}

pub(super) struct Edited {
    pub(super) server: Server,
    pub(super) lib: PathBuf,
    pub(super) shapes: PathBuf,
    pub(super) texts: BTreeMap<PathBuf, String>,
    _dir: TestDir,
}

impl Edited {
    pub(super) fn new(name: &str) -> Option<Self> {
        Self::with(name, LIB)
    }

    pub(super) fn with(name: &str, lib_text: &str) -> Option<Self> {
        let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
        Self::of_files(name, &[("Cargo.toml", manifest), ("src/lib.rs", lib_text), ("src/shapes.rs", SHAPES)])
    }

    /// A workspace of these files. The first two sources are those that the fields name.
    pub(super) fn of_files(name: &str, files: &[(&str, &str)]) -> Option<Self> {
        let driver = find_driver_binary()?;
        let dir = new_test_dir(name);
        // As the answers have it: on Windows a canonical path starts with `\\?\`.
        let root = PathBuf::from(uri_to_path(&path_to_uri(dir.0.canonicalize().unwrap().to_str().unwrap()))).join("ws");
        files.iter().for_each(|(file, text)| write(&root, file, text));
        try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");
        let sources: Vec<(PathBuf, String)> = files.iter().filter(|(file, _)| file.ends_with(".rs")).map(|(file, text)| (root.join(file), text.to_string())).collect();
        let (lib, shapes) = (sources[0].0.clone(), sources[1].0.clone());
        Some(Self { server: Server::start(&root), lib, shapes, texts: sources.into_iter().collect(), _dir: dir })
    }

    pub(super) fn edit(&mut self, file: &Path, text: &str) {
        self.server.open_with(file, text);
        self.texts.insert(file.to_path_buf(), text.to_string());
    }

    pub(super) fn ask(&mut self, method: &str, file: &Path, mark: &str, more: Value) -> Value {
        let (line, character) = place(&self.texts[file], mark);
        let mut params = json!({ "textDocument": { "uri": path_to_uri(file.to_str().unwrap()) }, "position": { "line": line, "character": character } });
        params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.server.send(json!({ "method": method, "params": params }))
    }

    /// The same about the name that starts at byte `at`.
    pub(super) fn ask_at(&mut self, method: &str, file: &Path, at: usize, more: Value) -> Value {
        let text = &self.texts[file];
        let mark = format!("{}|{}", &text[..at], &text[at..]);
        self.ask(method, file, &mark, more)
    }

    /// The lines, from 1, that `value` has places in, by file. They have to spell `name`.
    pub(super) fn lines(&self, value: &Value, file: &Path, name: &str) -> Vec<String> {
        let mut lines: Vec<(String, u64)> = Vec::new();
        for item in value.as_array().unwrap_or_else(|| panic!("no list: {value}")) {
            let file = item["uri"].as_str().map_or_else(|| file.to_path_buf(), |uri| PathBuf::from(uri_to_path(uri)));
            let (start, end) = (&item["range"]["start"], &item["range"]["end"]);
            let line = start["line"].as_u64().unwrap();
            let text = self.texts[&file].lines().nth(line as usize).unwrap();
            assert_eq!(&text[start["character"].as_u64().unwrap() as usize..end["character"].as_u64().unwrap() as usize], name, "{text}");
            lines.push((file.file_stem().unwrap().to_str().unwrap().to_string(), line + 1));
        }
        lines.sort();
        lines.into_iter().map(|(file, line)| format!("{file}:{line}")).collect()
    }

    /// The texts after the edits of a rename at `mark`.
    pub(super) fn renamed(&mut self, file: &Path, mark: &str, new_name: &str) -> BTreeMap<PathBuf, String> {
        let answer = self.ask("textDocument/rename", file, mark, json!({ "newName": new_name }));
        self.after(&answer).unwrap_or_else(|| panic!("{mark}: {answer}"))
    }

    /// The texts after the edits in `answer`.
    pub(super) fn after(&self, answer: &Value) -> Option<BTreeMap<PathBuf, String>> {
        let changes = answer["result"]["changes"].as_object()?;
        let mut texts = self.texts.clone();
        for (uri, edits) in changes {
            let text = texts.get_mut(Path::new(&uri_to_path(uri))).unwrap();
            let mut edits: Vec<(usize, usize, String)> = edits
                .as_array()
                .unwrap()
                .iter()
                .map(|edit| {
                    let at = |end: &str| {
                        let (line, character) = (edit["range"][end]["line"].as_u64().unwrap() as usize, edit["range"][end]["character"].as_u64().unwrap() as usize);
                        text.split_inclusive('\n').take(line).map(str::len).sum::<usize>() + character
                    };
                    (at("start"), at("end"), edit["newText"].as_str().unwrap().to_string())
                })
                .collect();
            edits.sort();
            for (start, end, new) in edits.into_iter().rev() {
                text.replace_range(start..end, &new);
            }
        }
        Some(texts)
    }
}

#[test]
fn the_uses_of_a_name_in_an_edited_document_are_where_they_are_now() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_edited_uses") else { return };
    let (lib, shapes) = (e.lib.clone(), e.shapes.clone());
    let now = LIB.replace("pub fn limit()", &format!("{ADDED}pub fn limit()")) + BROKEN;
    e.edit(&lib, &now);
    let all = lines_with(&now, "lib", "limit()");
    assert_eq!(all.len(), 4);
    // Asked in a line that was there, in a new one, where it is declared, and in another file.
    for (file, mark) in [(&lib, "config.grow() + lim|it()"), (&lib, "    lim|it() + taken"), (&lib, "pub fn lim|it"), (&shapes, "crate::lim|it")] {
        let found = e.ask("textDocument/references", file, mark, json!({ "context": { "includeDeclaration": true } }))["result"].clone();
        assert_eq!(e.lines(&found, file, "limit"), [&all[..], &lines_with(SHAPES, "shapes", "limit()")].concat(), "{mark}");
        if *file == lib {
            let found = e.ask("textDocument/documentHighlight", file, mark, json!({}))["result"].clone();
            assert_eq!(e.lines(&found, file, "limit"), all, "{mark}");
            let range = e.ask("textDocument/prepareRename", file, mark, json!({}));
            assert_eq!(
                (&range["result"]["placeholder"], range["result"]["range"]["start"]["line"].as_u64().unwrap()),
                (&json!("limit"), u64::from(place(&now, mark).0)),
                "{range}"
            );
        }
        let renamed = e.renamed(file, mark, "most");
        let expected = now.replace("limit()", "most()");
        assert_eq!((renamed[&lib].as_str(), renamed[&shapes].as_str()), (expected.as_str(), SHAPES.replace("limit", "most").as_str()), "{mark}");
    }
    // A field, which has both names in the braces of a new literal.
    let renamed = e.renamed(&lib, "self.si|ze", "width");
    let expected =
        now.replace("pub size", "pub width").replace("self.size", "self.width").replace("Config { size }", "Config { width: size }").replace("{ size: taken }", "{ width: taken }");
    assert_eq!(renamed[&lib], expected);
    // A method, asked about in new text.
    assert_eq!(e.renamed(&lib, "let size = config.gr|ow", "more")[&lib], now.replace("grow", "more"));
    // The calls in new text are in the call hierarchy, and those from the index where they are now.
    for (mark, method, end, expected) in [
        ("pub fn lim|it", "incomingCalls", "from", [("added", "limit() + taken"), ("area", "crate::limit()"), ("first", "limit()\n}"), ("grow", "limit()\n    }")]),
        ("pub fn add|ed", "outgoingCalls", "to", [("area", "area(shape) + text"), ("grow", "grow();"), ("len", "len() as u8"), ("limit", "limit() + taken")]),
    ] {
        let item = e.ask("textDocument/prepareCallHierarchy", &lib, mark, json!({}))["result"][0].clone();
        let calls = e.server.send(json!({ "method": format!("callHierarchy/{method}"), "params": { "item": item } }))["result"].clone();
        let mut calls: Vec<(String, u64)> =
            calls.as_array().unwrap().iter().map(|call| (call[end]["name"].as_str().unwrap().to_string(), call["fromRanges"][0]["start"]["line"].as_u64().unwrap())).collect();
        calls.sort();
        let line = |mark: &str| [&now, SHAPES].into_iter().find_map(|text| Some(text[..text.find(mark)?].matches('\n').count() as u64)).unwrap();
        assert_eq!(calls, expected.map(|(name, mark)| (name.to_string(), line(mark))), "{method}");
    }
    // What only the new text has.
    assert_eq!(e.renamed(&lib, "pub fn add|ed", "extra")[&lib], now.replace("added", "extra"));
    assert_eq!(e.renamed(&lib, "let area = lim|it", "most")[&lib], now.replace("other(limit", "other(most").replace("area = limit", "area = most"));
}

#[test]
fn answers_lead_to_the_lines_that_files_have_now() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_edited_places") else { return };
    let (lib, shapes) = (e.lib.clone(), e.shapes.clone());
    let shapes_edited = SHAPES.replace("shape.side * crate::limit()", "shape.side + crate::limit()");
    let new_shapes = format!("//! Shapes.\n\n/// New.\npub struct Dot;\n\n{shapes_edited}{BROKEN}");
    let at = |text: &str, mark: &str| u64::from(place(text, mark).0);
    // First the other file is open and edited, then it is closed and was changed on disk.
    for is_open in [true, false] {
        if is_open {
            e.edit(&shapes, &new_shapes);
        } else {
            e.server.notify(json!({ "method": "textDocument/didClose", "params": { "textDocument": { "uri": path_to_uri(shapes.to_str().unwrap()) } } }));
            std::fs::write(&shapes, &new_shapes).unwrap();
            e.server.notify(json!({ "method": "workspace/didChangeWatchedFiles", "params": { "changes": [{ "uri": path_to_uri(shapes.to_str().unwrap()), "type": 2 }] } }));
        }
        let what = if is_open { "open" } else { "closed" };
        let found = e.ask("textDocument/references", &lib, "pub fn lim|it", json!({ "context": { "includeDeclaration": false } }))["result"].clone();
        assert_eq!(e.lines(&found, &lib, "limit"), [lines_with(LIB, "lib", "+ limit()"), lines_with(&new_shapes, "shapes", "limit()")].concat(), "{what}");
        assert_eq!(e.renamed(&lib, "pub fn lim|it", "most")[&shapes], new_shapes.replace("limit", "most"), "{what}");
        for (method, file, mark, name) in [
            ("textDocument/typeDefinition", &lib, "second(sha|pe", "Shape"),
            ("textDocument/definition", &lib, "    ar|ea(", "area"),
            ("textDocument/implementation", &lib, "{area, Gro|ws", "Shape"),
            ("textDocument/implementation", &shapes, "trait Gro|ws", "Shape"),
        ] {
            let found = e.ask(method, file, mark, json!({}))["result"].clone();
            let found = if found.is_array() { found } else { json!([found]) };
            let mark = match (method, name) {
                ("textDocument/implementation", _) => "impl Grows for Shape",
                (_, "area") => "pub fn area",
                _ => "pub struct Shape",
            };
            assert_eq!(e.lines(&found, file, name), lines_with(&new_shapes, "shapes", mark), "{what}: {method} {mark}");
        }
        let symbols = e.server.send(json!({ "method": "workspace/symbol", "params": { "query": "area" } }))["result"].clone();
        let area = symbols.as_array().unwrap().iter().find(|symbol| symbol["name"] == "area").unwrap()["location"].clone();
        assert_eq!(e.lines(&json!([area]), &lib, "area"), lines_with(&new_shapes, "shapes", "pub fn area"), "{what}");

        // Who calls a function, and what one calls that has moved.
        for (file, mark, method, other, call) in
            [(&lib, "pub fn lim|it", "incomingCalls", "from", "crate::limit"), (&shapes, "pub fn ar|ea", "outgoingCalls", "to", "crate::limit")]
        {
            let item = e.ask("textDocument/prepareCallHierarchy", file, mark, json!({}))["result"][0].clone();
            assert_eq!(item["selectionRange"]["start"]["line"], json!(at(&e.texts[file], mark)), "{what}: {item}");
            let calls = e.server.send(json!({ "method": format!("callHierarchy/{method}"), "params": { "item": item } }))["result"].clone();
            let calls = calls.as_array().unwrap().iter().map(|call| (call[other]["name"].as_str().unwrap().to_string(), call["fromRanges"][0]["start"]["line"].as_u64().unwrap()));
            let name = if other == "from" { "area" } else { "limit" };
            assert_eq!(calls.filter(|(of, _)| of == name).collect::<Vec<_>>(), [(name.to_string(), at(&new_shapes, &format!("|{call}")))], "{what}: {method}");
        }
        let item = e.ask("textDocument/prepareTypeHierarchy", &shapes, "struct Sha|pe", json!({}))["result"][0].clone();
        let above = e.server.send(json!({ "method": "typeHierarchy/supertypes", "params": { "item": item } }))["result"].clone();
        let above = above.as_array().unwrap().iter().find(|item| item["name"] == "Grows").unwrap_or_else(|| panic!("{what}: {above}"));
        assert_eq!(above["selectionRange"]["start"]["line"], json!(at(&new_shapes, "trait |Grows")), "{what}");
    }
}

#[test]
fn a_rename_finds_the_uses_that_no_index_leads_to() {
    let _lock = lock_indexer_test();
    // It calls a function that is written later.
    let early = format!("{LIB}\npub fn early() -> u8 {{\n    shapes::later(2)\n}}\n");
    let Some(mut e) = Edited::with("ridx_edited_unknown", &early) else { return };
    let (lib, shapes) = (e.lib.clone(), e.shapes.clone());
    let new_shapes = format!("{SHAPES}\npub fn later(by: u8) -> u8 {{\n    by\n}}\n{BROKEN}");
    e.edit(&shapes, &new_shapes);
    for (file, mark) in [(&shapes, "pub fn lat|er"), (&lib, "shapes::lat|er(2)")] {
        let found = e.ask("textDocument/references", file, mark, json!({ "context": { "includeDeclaration": true } }))["result"].clone();
        assert_eq!(e.lines(&found, file, "later"), [lines_with(&early, "lib", "later"), lines_with(&new_shapes, "shapes", "later")].concat(), "{mark}");
        assert_eq!(e.ask("textDocument/prepareRename", file, mark, json!({}))["result"]["placeholder"], "later", "{mark}");
        let renamed = e.renamed(file, mark, "after");
        assert_eq!((&renamed[&lib], &renamed[&shapes]), (&early.replace("later", "after"), &new_shapes.replace("later", "after")), "{mark}");
    }

    let callers = |e: &mut Edited, mark: &str| {
        let item = e.ask("textDocument/prepareCallHierarchy", &shapes, mark, json!({}))["result"][0].clone();
        let calls = e.server.send(json!({ "method": "callHierarchy/incomingCalls", "params": { "item": item } }))["result"].clone();
        let mut callers: Vec<String> = calls.as_array().unwrap().iter().map(|call| call["from"]["name"].as_str().unwrap().to_string()).collect();
        callers.sort();
        callers
    };
    assert_eq!(callers(&mut e, "pub fn lat|er"), ["early"]);

    // A file that is not open, changed on disk and has a new use.
    let new_lib = LIB
        .replace("pub fn limit()", "pub fn more(shape: &Shape) -> u8 {\n    shape.side + area(shape)\n}\n\npub fn made() -> fn(&Shape) -> u8 {\n    area\n}\n\npub fn limit()")
        + BROKEN;
    std::fs::write(&lib, &new_lib).unwrap();
    e.texts.insert(lib.clone(), new_lib.clone());
    let renamed = e.renamed(&shapes, "pub fn ar|ea", "surface");
    assert_eq!((&renamed[&lib], &renamed[&shapes]), (&new_lib.replace("area", "surface"), &new_shapes.replace("fn area", "fn surface")));
    // The index knows no use of the field in it.
    let found = e.ask("textDocument/references", &shapes, "pub si|de", json!({ "context": { "includeDeclaration": false } }))["result"].clone();
    assert_eq!(e.lines(&found, &shapes, "side"), [lines_with(&new_lib, "lib", ".side"), lines_with(&new_shapes, "shapes", ".side")].concat());
    assert_eq!(callers(&mut e, "pub fn ar|ea"), ["made", "more", "second"]);
}

/// It is a variant or a constant, or declares a variable.
#[test]
fn a_name_in_a_pattern_of_new_text() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_edited_patterns") else { return };
    let lib = e.lib.clone();
    let new =
        "\npub const MOST: u8 = 9;\npub fn seen(of: Option<u8>) -> u8 {\n    match of {\n        None => 0,\n        Some(MOST) => 1,\n        Some(Other) => Other,\n    }\n}\n";
    let text = format!("{LIB}{new}");
    e.edit(&lib, &text);
    for (mark, file, line) in [("|None => 0", "option.rs", "None,"), ("Some(|MOST)", "lib.rs", "pub const MOST: u8 = 9;"), ("Some(|Other)", "lib.rs", "Some(Other) => Other,")] {
        let answer = e.ask("textDocument/definition", &lib, mark, json!({}))["result"].clone();
        let found = PathBuf::from(uri_to_path(answer["uri"].as_str().unwrap_or_else(|| panic!("{mark}: {answer}"))));
        let there = if found == lib { text.clone() } else { std::fs::read_to_string(&found).unwrap() };
        assert_eq!(
            (found.file_name().unwrap().to_str(), there.lines().nth(answer["range"]["start"]["line"].as_u64().unwrap() as usize).unwrap().trim()),
            (Some(file), line),
            "{mark}"
        );
    }
}

#[test]
fn a_type_parameter_is_renamed_in_a_file_that_no_crate_compiles() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::with("ridx_edited_off", &format!("{LIB}\n#[cfg(any())]\nmod off;\n")) else { return };
    let off = e.lib.with_file_name("off.rs");
    let text = "pub fn held<K, V: Into<K>>(key: K, value: V) -> Vec<K> {\n    vec![key, value.into()]\n}\n\npub fn other<K>(key: K) -> K {\n    key\n}\n";
    std::fs::write(&off, text).unwrap();
    let now = format!("// New.\n{text}{BROKEN}");
    e.edit(&off, &now);
    for mark in ["held<|K", "(key: |K, value"] {
        assert_eq!(e.ask("textDocument/prepareRename", &off, mark, json!({}))["result"]["placeholder"], "K", "{mark}");
        let expected = now.replace("held<K, V: Into<K>>(key: K, value: V) -> Vec<K>", "held<Key, V: Into<Key>>(key: Key, value: V) -> Vec<Key>");
        assert_eq!(e.renamed(&off, mark, "Key")[&off], expected, "{mark}");
    }
}

#[test]
fn a_rename_leaves_what_stands_for_something_else_by_now() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_edited_others") else { return };
    let lib = e.lib.clone();
    // The name is imported from somewhere else by now.
    let other = LIB.replace("use shapes::{area,", "use own::area;\nuse shapes::{").to_string()
        + "\npub mod own {\n    pub fn area(shape: &super::Shape) -> u8 {\n        shape.side\n    }\n}\n"
        + BROKEN;
    e.edit(&lib, &other);
    let shapes = e.shapes.clone();
    let renamed = e.renamed(&shapes, "pub fn ar|ea", "surface");
    assert_eq!((renamed[&lib].as_str(), renamed[&shapes].as_str()), (other.as_str(), SHAPES.replace("fn area", "fn surface").as_str()));
    // Nothing tells what a method is of a value that has no type.
    let unknown = LIB.replace("pub fn first(", "pub fn unknown() -> u8 {\n    nowhere().grow()\n}\n\npub fn first(") + BROKEN;
    e.edit(&lib, &unknown);
    let answer = e.ask("textDocument/rename", &lib, "pub fn gr|ow", json!({ "newName": "more" }));
    assert!(answer["error"]["message"].as_str().is_some_and(|message| message.contains("is not indexed yet")), "{answer}");
    // A keyword is no name.
    e.edit(&lib, &(LIB.replace("    pub fn grow(", "    pub fn less(&self) -> u8 {\n        self.size - 1\n    }\n    pub fn grow(") + BROKEN));
    assert!(e.ask("textDocument/prepareRename", &lib, "se|lf.size - 1", json!({}))["error"].is_object());
}
