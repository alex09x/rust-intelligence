/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An item whose declaration was edited is still the one that the index knows, wherever the line of that is now.

use super::edited_questions_tests::{Edited, BROKEN, LIB, SHAPES};
use super::lock_indexer_test;
use super::open_project::Project;
use ridx_format::raw_names;
use serde_json::json;

/// `text` with `new` for the name `name`.
fn with_name(text: &str, name: &str, new: &str) -> String {
    let mut text = text.to_string();
    for place in raw_names::places(&text.clone(), name).collect::<Vec<_>>().into_iter().rev() {
        text.replace_range(place, new);
    }
    text
}

/// Each kind of item: its file, its name, the line that declares it, and a use with the file of that.
const DECLARED: [(&str, &str, &str, (&str, &str)); 9] = [
    ("lib", "Config", "pub struct Config {", ("lib", "first(config: &Con|fig)")),
    ("lib", "size", "    pub size: u8,", ("lib", "self.si|ze")),
    ("lib", "grow", "    pub fn grow(&self) -> u8 {", ("lib", "config.gr|ow()")),
    ("lib", "limit", "pub fn limit() -> u8 {", ("shapes", "crate::lim|it()")),
    ("shapes", "Shape", "pub struct Shape {", ("lib", "second(shape: &Sha|pe)")),
    ("shapes", "side", "    pub side: u8,", ("shapes", "self.si|de")),
    ("shapes", "Grows", "pub trait Grows {", ("shapes", "impl Gro|ws")),
    ("shapes", "by", "    fn by(&self) -> u8;", ("lib", "shape.b|y()")),
    ("shapes", "area", "pub fn area(shape: &Shape) -> u8 {", ("lib", "    ar|ea(shape)")),
];

#[test]
fn an_item_is_found_from_its_edited_declaration_and_that_from_its_uses() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_edited_declarations") else { return };
    let (lib, shapes) = (e.lib.clone(), e.shapes.clone());
    let found = |e: &mut Edited, file: &std::path::Path, mark: &str, name: &str| {
        let found = e.ask("textDocument/references", file, mark, json!({ "context": { "includeDeclaration": true } }))["result"].clone();
        e.lines(&found, file, name).len()
    };
    for (of, name, line, (other, mark)) in DECLARED {
        e.edit(&lib, LIB);
        e.edit(&shapes, SHAPES);
        let asked = [(of, line.replacen(name, &format!("|{name}"), 1)), (other, mark.to_string())].map(|(file, mark)| (if file == "lib" { &lib } else { &shapes }, mark));
        let counts = asked.each_ref().map(|(file, mark)| found(&mut e, file, mark, name));
        for above in ["", "/// One.\n", "/// One.\n/// Two.\n#[allow(unused)]\n"] {
            let [now_lib, now_shapes] = [("lib", LIB), ("shapes", SHAPES)].map(|(file, text)| {
                let text = if file == of { text.replacen(line, &format!("{above}{line} // Edited."), 1) } else { text.to_string() };
                text + BROKEN
            });
            e.edit(&lib, &now_lib);
            e.edit(&shapes, &now_shapes);
            let expected = [&now_lib, &now_shapes].map(|text| with_name(text, name, "other"));
            for ((file, mark), count) in asked.iter().zip(counts) {
                let renamed = e.renamed(file, mark, "other");
                assert_eq!([&renamed[&lib], &renamed[&shapes]], [&expected[0], &expected[1]], "{above}{mark}");
                assert_eq!(found(&mut e, file, mark, name), count, "{above}{mark}");
            }
        }
    }
}

#[test]
fn the_callers_of_an_edited_function_and_one_that_was_moved() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_edited_callers") else { return };
    let (lib, shapes) = (e.lib.clone(), e.shapes.clone());
    let limit = "pub fn limit() -> u8 {\n    3\n}\n\n";
    let edited = "/// Doc.\npub fn limit() -> u8 { // Edited.\n    4\n}\n\n";
    let now = LIB.replace(limit, edited) + BROKEN;
    e.edit(&lib, &now);
    let item = e.ask("textDocument/prepareCallHierarchy", &lib, "pub fn lim|it", json!({}))["result"][0].clone();
    let calls = e.server.send(json!({ "method": "callHierarchy/incomingCalls", "params": { "item": item } }))["result"].clone();
    let mut callers: Vec<&str> = calls.as_array().unwrap().iter().map(|call| call["from"]["name"].as_str().unwrap()).collect();
    callers.sort();
    assert_eq!(callers, ["area", "first", "grow"]);
    // There, and behind all others.
    for now in [now, LIB.replace(limit, "") + "\n" + edited + BROKEN] {
        e.edit(&lib, &now);
        for (file, mark) in [(&lib, "pub fn lim|it"), (&lib, "config.grow() + lim|it"), (&shapes, "crate::lim|it")] {
            let renamed = e.renamed(file, mark, "most");
            assert_eq!([&renamed[&lib], &renamed[&shapes]], [&with_name(&now, "limit", "most"), &with_name(SHAPES, "limit", "most")], "{mark}");
        }
    }
}

/// A field, a variant, a macro and a type parameter that no index has stand for themselves where they are declared, and not for an item that
/// has the same name.
#[test]
fn names_where_new_text_declares_them() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new(&[("lib.rs", "pub fn size() {}\n")]) else { return };
    let text = "pub fn size() {}\npub struct Round;\npub struct Area<T: Clone> {\n    pub size: T,\n}\npub enum Shape {\n    Round(Round),\n}\npub fn area() {\n    macro_rules! area {\n        () => {};\n    }\n    area!();\n}\n";
    for (mark, line, shown) in [
        ("pub |size: T", "pub size: T,", ["app::Area", "pub size: T"]),
        ("    |Round(Round)", "Round(Round),", ["app::Shape", "Round(Round)"]),
        ("Area<|T", "pub struct Area<T: Clone> {", ["", "pub struct Area<T: Clone>"]),
        ("macro_rules! |area", "macro_rules! area {", ["", "macro_rules! area"]),
        ("    |area!()", "macro_rules! area {", ["", "macro_rules! area"]),
    ] {
        assert_eq!(project.definition("lib.rs", text, mark, &[("lib.rs", text)]), Some(format!("lib.rs: {line}")), "{mark}");
        let shown: Vec<&str> = shown.into_iter().filter(|line| !line.is_empty()).collect();
        assert_eq!(project.hover_at("lib.rs", text, mark).0, shown, "{mark}");
    }
}

/// In the body of a struct or an enum the name of a type or a constant is a use. That of a field, a variant or a parameter is none, nor is one
/// in an attribute.
#[test]
fn a_name_in_the_body_of_a_new_type() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_edited_bodies") else { return };
    let lib = e.lib.clone();
    let added = "pub const SIDES: usize = 4;
pub struct Added {
    #[allow(limit)]
    one: Config,
    pub(crate) two: Vec<Option<crate::Config>>,
    call: fn(limit: Config) -> [u8; SIDES],
    limit: u8,
}
pub enum Kind {
    Config,
    One(Config, [u8; SIDES]),
    Two { size: Config, limit: u8 },
}
pub struct Pair(Config, pub Option<Config>);
pub union Bits {
    of: std::mem::ManuallyDrop<Config>,
}
";
    let now = LIB.replace("pub fn limit()", &format!("{added}pub fn limit()")) + BROKEN;
    e.edit(&lib, &now);
    let renamed = with_name(&now, "Config", "Whole").replace("    Whole,\n", "    Config,\n");
    for mark in [
        "pub struct Con|fig {",
        "first(config: &Con|fig)",
        "one: Con|fig",
        "crate::Con|fig",
        "fn(limit: Con|fig)",
        "One(Con|fig",
        "size: Con|fig",
        "Pair(Con|fig",
        "ManuallyDrop<Con|fig",
    ] {
        assert_eq!(e.renamed(&lib, mark, "Whole")[&lib], renamed, "{mark}");
    }
    let renamed = with_name(&now, "SIDES", "EDGES");
    assert_eq!(["const SI|DES", "One(Config, [u8; SI|DES"].map(|mark| e.renamed(&lib, mark, "EDGES")[&lib] == renamed), [true; 2]);
    // The function, and nothing that only has its name.
    let renamed = ["pub fn limit()", "size + limit()", "grow() + limit()"].into_iter().fold(now.clone(), |text, line| text.replace(line, &line.replace("limit", "most")));
    assert_eq!(e.renamed(&lib, "pub fn lim|it", "most")[&lib], renamed);
}

/// Behind a comment that ends with a dot a name is no member of something.
#[test]
fn names_behind_comments() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_edited_comments") else { return };
    let (lib, shapes) = (e.lib.clone(), e.shapes.clone());
    let added = "pub fn added(config: Config) -> u8 {
    // It is the most.
    limit();
    // One of two.
    match config {
        // The first.
        given if given.size > 1 => given.size,
        _ => /* Else. */ limit(),
    }
}

";
    let now = LIB.replace("pub fn limit()", &format!("{added}pub fn limit()")) + BROKEN;
    e.edit(&lib, &now);
    assert_eq!(e.renamed(&shapes, "crate::lim|it", "most")[&lib], with_name(&now, "limit", "most"));
    assert_eq!(e.renamed(&lib, "    lim|it();", "most")[&lib], with_name(&now, "limit", "most"));
    assert_eq!(e.renamed(&lib, "giv|en if", "taken")[&lib], with_name(&now, "given", "taken"));
    let hover = e.ask("textDocument/hover", &lib, "=> giv|en", json!({}))["result"]["contents"]["value"].to_string();
    assert!(hover.contains("given: Config"), "{hover}");
    let definition = e.ask("textDocument/definition", &lib, "    lim|it();", json!({}))["result"].clone();
    let definition = if definition.is_array() { definition } else { json!([definition]) };
    assert_eq!(e.lines(&definition, &lib, "limit"), super::edited_questions_tests::lines_with(&now, "lib", "pub fn limit()"));
}
