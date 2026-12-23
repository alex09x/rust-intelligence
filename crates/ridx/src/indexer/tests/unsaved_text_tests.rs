/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Answers about texts that are not saved: names declared since the index was built, places on lines that moved, members
//! typed in the open file of another crate. Two crates have a type at the same path, `shape::Shape`.

use super::completion_import_tests::offered;
use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use serde_json::{json, Value};
use std::path::Path;

const LEFT: &str = "pub mod shape;\n\n#[macro_export]\nmacro_rules! sized {\n    ($e:expr) => {\n        $e * 2\n    };\n}\n";

const LEFT_SHAPE: &str = r#"/// Of the left.
pub struct Shape {
    pub width: u32,
}

pub trait Area {
    /// How large.
    fn area(&self) -> u32;
}

impl Shape {
    pub fn left_side(&self) -> u32 {
        self.width
    }
}

impl Area for Shape {
    fn area(&self) -> u32 {
        self.width * self.width
    }
}
"#;

const RIGHT_SHAPE: &str = "/// Of the right.\npub struct Shape {\n    pub height: u32,\n}\n\nimpl Shape {\n    pub fn right_side(&self) -> u32 {\n        self.height\n    }\n}\n";

const APP: &str = r#"use left::shape::{Area, Shape as Left};
use right::shape::Shape as Right;

pub fn sides(left: &Left, right: &Right) -> u32 {
    left.left_side() + right.right_side() + left.area() + left::sized!(2)
}
"#;

/// Lines at the end of `APP` that are not in the index.
const TYPED: &str = r#"
struct Fresh {
    inner: u32,
}

impl Fresh {
    fn make(inner: u32) -> Self {
        Fresh { inner }
    }
}

fn typed(right: &Right) -> u32 {
    let fresh = Fresh::make(1);
    right.r;
    fresh.inner
}
"#;

/// The file and the 0-based line of each place in an answer.
fn places(answer: &Value) -> Vec<(String, u64)> {
    let one = |at: &Value| {
        let uri = at["uri"].as_str().or(at["targetUri"].as_str())?;
        let line = at["range"]["start"]["line"].as_u64().or(at["targetSelectionRange"]["start"]["line"].as_u64())?;
        Some((uri.rsplit("/ws/").next()?.to_string(), line))
    };
    answer.as_array().map_or_else(|| one(answer).into_iter().collect(), |all| all.iter().filter_map(one).collect())
}

/// The 0-based line of `part` in `text`.
fn line_of(text: &str, part: &str) -> u64 {
    u64::from(place(text, &format!("|{part}")).0)
}

#[test]
fn a_text_that_is_not_saved_is_answered_as_it_reads() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_unsaved_text");
    let root = dir.0.canonicalize().unwrap().join("ws");
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"left\", \"right\", \"app\"]\nresolver = \"2\"\n");
    for (name, dependencies) in [("left", ""), ("right", ""), ("app", "left = { path = \"../left\" }\nright = { path = \"../right\" }\n")] {
        write(&root, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependencies}"));
    }
    for (file, text) in
        [("left/src/lib.rs", LEFT), ("left/src/shape.rs", LEFT_SHAPE), ("right/src/lib.rs", "pub mod shape;\n"), ("right/src/shape.rs", RIGHT_SHAPE), ("app/src/lib.rs", APP)]
    {
        write(&root, file, text);
    }
    try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");

    names_declared_since(&mut Server::start(&root), &root);
    places_on_moved_lines(&mut Server::start(&root), &root);
    declarations_changed_in_their_open_file(&mut Server::start(&root), &root);
    members_of_the_type_of_the_right_crate(&mut Server::start(&root), &root);
}

fn names_declared_since(server: &mut Server, root: &Path) {
    let (file, text) = (root.join("app/src/lib.rs"), format!("// moved\n{APP}{TYPED}"));
    for (mark, declared) in
        [("= |Fresh::make", "struct Fresh"), ("Fresh::|make(1)", "fn make"), ("|fresh.inner", "let fresh"), ("fresh.|inner", "inner: u32,"), ("-> |Self", "impl Fresh")]
    {
        let found = places(&server.ask("definition", &file, &text, mark));
        assert_eq!(found, [("app/src/lib.rs".to_string(), line_of(&text, declared))], "{mark}");
    }
    let of_type = places(&server.ask("typeDefinition", &file, &text, "|fresh.inner"));
    assert_eq!(of_type, [("app/src/lib.rs".to_string(), line_of(&text, "struct Fresh"))]);
    let hover = server.ask("hover", &file, &text, "Fresh::|make(1)");
    assert!(hover["contents"]["value"].as_str().is_some_and(|text| text.contains("fn make(inner: u32) -> Self")), "{hover}");
    let help = server.ask("signatureHelp", &file, &text, "make(|1)");
    assert!(help["signatures"][0]["label"].as_str().is_some_and(|label| label.contains("make(inner: u32)")), "{help}");
}

fn places_on_moved_lines(server: &mut Server, root: &Path) {
    let moved = |text: &str| format!("// one\n// two\n{text}");
    let (left, shape, app) = (moved(LEFT), moved(LEFT_SHAPE), moved(APP));
    server.open_with(&root.join("left/src/lib.rs"), &left);
    server.open_with(&root.join("left/src/shape.rs"), &shape);
    let file = root.join("app/src/lib.rs");
    let expected = |file: &str, text: &str, part: &str| vec![(file.to_string(), line_of(text, part))];
    for (method, mark, places_in, text, part) in [
        ("definition", "left::|sized!", "left/src/lib.rs", &left, "macro_rules! sized"),
        ("definition", "left.|area()", "left/src/shape.rs", &shape, "fn area(&self) -> u32 {"),
        ("declaration", "left.|area()", "left/src/shape.rs", &shape, "fn area(&self) -> u32;"),
        ("definition", "left.|left_side()", "left/src/shape.rs", &shape, "pub fn left_side"),
    ] {
        assert_eq!(places(&server.ask(method, &file, &app, mark)), expected(places_in, text, part), "{method} {mark}");
    }
    // A local can be renamed there: its range is that of the name under the cursor.
    let (line, start) = place(&app, "|left.left_side()");
    let range = server.ask("prepareRename", &file, &app, "le|ft.left_side()");
    let range = if range["range"].is_object() { &range["range"] } else { &range };
    assert_eq!(*range, json!({ "start": { "line": line, "character": start }, "end": { "line": line, "character": start + 4 } }));
}

/// The calls are as they were indexed, and what they call is being changed.
fn declarations_changed_in_their_open_file(server: &mut Server, root: &Path) {
    let changed = format!("// one\n// two\n{}", LEFT_SHAPE.replace("fn left_side(&self)", "fn left_side(&self, scale: u32)"));
    server.open_with(&root.join("left/src/shape.rs"), &changed);
    let file = root.join("app/src/lib.rs");
    let help = server.ask("signatureHelp", &file, APP, "left_side(|)");
    assert_eq!(help["signatures"][0]["label"], "fn left_side(&self, scale: u32) -> u32", "{help}");
    // The method of the impl has no docs of its own, and those of the trait are two lines further down.
    let hover = server.ask("hover", &file, APP, "left.|area()");
    assert!(hover["contents"]["value"].as_str().is_some_and(|text| text.contains("How large.")), "{hover}");
}

fn members_of_the_type_of_the_right_crate(server: &mut Server, root: &Path) {
    let file = root.join("app/src/lib.rs");
    let text = format!("{APP}{TYPED}");
    // Its own fields and methods, without those of traits and the postfix templates (`return`).
    let members = |answer: Value| -> Vec<String> {
        let of_kind = answer["items"].as_array().unwrap().iter().filter(|item| matches!(item["kind"].as_u64(), Some(2 | 5)));
        let mut labels: Vec<String> = of_kind.filter_map(|item| item["label"].as_str()).filter(|label| !label.contains("(as ")).map(str::to_string).collect();
        labels.sort();
        labels
    };
    assert_eq!(members(server.ask("completion", &file, &text, "right.|r;")), ["height", "right_side"], "nothing of the `shape::Shape` of the other crate");

    // Typed in the open file of the crate the type is of.
    let added = RIGHT_SHAPE.replace("impl Shape {\n", "impl Shape {\n    pub fn rounded(&self) -> u32 {\n        1\n    }\n\n");
    server.open_with(&root.join("right/src/shape.rs"), &added);
    assert_eq!(members(server.ask("completion", &file, &text, "right.r|;")), ["right_side", "rounded"]);

    // A name of the prelude is there without an import, once.
    let text = format!("{APP}\npub fn names() {{\n    let _ = Strin;\n}}\n");
    let strings: Vec<_> = offered(server.ask("completion", &file, &text, "= Strin|;")["items"].as_array().unwrap()).into_iter().filter(|(label, _)| label == "String").collect();
    assert_eq!(strings, [("String".to_string(), None)]);
}
