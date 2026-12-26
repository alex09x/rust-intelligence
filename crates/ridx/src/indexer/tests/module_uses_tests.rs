/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Uses of modules that the index does not have: in `pub(in crate::shapes)`, and in code that a `#[cfg(…)]` leaves out.

use super::edited_questions_tests::Edited;
use super::lock_indexer_test;
use super::uses_left_out_tests::{assert_renamed, project};
use crate::lsp::protocol::path_to_uri;
use serde_json::{json, Value};

const SHAPES: &str = "pub mod «shapes» {
    pub mod «round» {
        pub(in crate::«shapes») struct Disk {
            pub(in crate::«shapes»::«round») radius: u8,
        }
        impl Disk {
            pub(in super::super::«shapes») fn area(&self) -> u8 {
                self.radius
            }
        }
        pub(in crate::«shapes») struct Ring(pub(in crate::«shapes») u8);
        #[cfg(elsewhere)]
        pub(in crate::«shapes») fn far() {}
        pub fn shapes(shapes: u8) -> u8 {
            shapes
        }
    }
    pub fn both(ring: «round»::Ring, disk: «round»::Disk) -> u8 {
        ring.0 + disk.area()
    }
}
";

#[test]
fn a_rename_of_a_module_changes_the_paths_of_visibilities() {
    let _lock = lock_indexer_test();
    let Some((mut e, files)) = project("ridx_module_paths", &[("src/lib.rs", SHAPES), ("src/other.rs", "")]) else { return };
    assert_renamed(&mut e, &files, ["shapes", "round"].into_iter());
    for name in ["shapes", "round"] {
        let count = SHAPES.matches(&format!("«{name}»")).count();
        let at = super::new_item_tests::with_name(&files[0].1, "", "").find(&format!("mod {name}")).unwrap() + 4;
        let answer = e.ask_at("textDocument/references", &files[0].0, at, json!({ "context": { "includeDeclaration": true } }));
        assert_eq!(answer["result"].as_array().map(Vec::len), Some(count), "{name}: {answer}");
    }
}

const LIB: &str = "mod area;
pub fn near() -> u8 {
    area::size()
}
#[cfg(elsewhere)]
pub fn far() -> u8 {
    area::size()
}
#[cfg(elsewhere)]
pub fn other() -> u8 {
    use lost::area;
    area::size()
}
";

#[test]
fn a_module_is_renamed_from_code_that_is_left_out() {
    let _lock = lock_indexer_test();
    let Some((mut e, files)) = project("ridx_module_from_left_out", &[("src/lib.rs", LIB), ("src/area.rs", "pub fn size() -> u8 {\n    1\n}\n")]) else { return };
    let lib = files[0].0.clone();
    for mark in ["mod |area", "near() -> u8 {\n    |area", "far() -> u8 {\n    |area"] {
        let at = LIB.find(&mark.replace('|', "")).unwrap() + mark.find('|').unwrap();
        let answer = e.ask_at("textDocument/rename", &lib, at, json!({ "newName": "place" }));
        let changes = answer["result"]["documentChanges"].as_array().unwrap_or_else(|| panic!("{mark}: {answer}")).clone();
        let edits = changes.iter().filter_map(|change| change["edits"].as_array()).flatten();
        let mut lines: Vec<u64> = edits.map(|edit| edit["range"]["start"]["line"].as_u64().unwrap()).collect();
        lines.sort_unstable();
        assert_eq!(lines, [0, 2, 6], "{mark}: {answer}");
        let moved: Vec<&Value> = changes.iter().filter(|change| change["kind"] == "rename").collect();
        assert!(moved.len() == 1 && moved[0]["newUri"].as_str().is_some_and(|uri| uri.ends_with("/src/place.rs")), "{mark}: {answer}");
    }
    // This one is of a crate that is not there. A module of its name is no guess to go by.
    let at = LIB.rfind("area::size").unwrap();
    let answer = e.ask_at("textDocument/rename", &lib, at, json!({ "newName": "place" }));
    let expected = "Cannot rename `area`: a `cfg` leaves the code out here, and it is not known what the name stands for";
    assert_eq!(answer["error"]["message"], expected, "{answer}");
}

/// Asked again, the file is found that a `mod` line had named all along.
#[test]
fn a_module_that_is_written_after_the_line_that_names_it() {
    let _lock = lock_indexer_test();
    let lib = "pub fn limit() -> u8 {\n    1\n}\n#[cfg(elsewhere)]\nmod late;\n";
    let Some((mut e, files)) = project("ridx_module_written_later", &[("src/lib.rs", lib), ("src/other.rs", "")]) else { return };
    let file = files[0].0.clone();
    let ask = |e: &mut Edited| {
        let answer = e.ask("textDocument/references", &file, "fn |limit", json!({ "context": { "includeDeclaration": false } }));
        answer["result"].as_array().unwrap_or_else(|| panic!("{answer}")).iter().map(|one| one["uri"].as_str().unwrap().rsplit('/').next().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert!(ask(&mut e).is_empty());
    let late = file.with_file_name("late.rs");
    std::fs::write(&late, "pub fn far() -> u8 {\n    crate::limit()\n}\n").unwrap();
    e.server.notify(json!({ "method": "workspace/didChangeWatchedFiles", "params": { "changes": [{ "uri": path_to_uri(late.to_str().unwrap()), "type": 1 }] } }));
    assert_eq!(ask(&mut e), ["late.rs"]);
}

/// A module whose file only includes another one keeps what the index has of it, while other text of the crate is edited.
#[test]
fn a_module_that_includes_its_items() {
    let _lock = lock_indexer_test();
    let lib = "mod made;\npub fn first() -> u8 {\n    made::start().size\n}\n";
    let made = "pub struct Made {\n    pub size: u8,\n}\npub fn start() -> Made {\n    Made { size: 1 }\n}\n";
    let Some((mut e, files)) = project("ridx_module_included", &[("src/lib.rs", lib), ("src/made.rs", "include!(\"made.inc.rs\");\n"), ("src/made.inc.rs", made)]) else { return };
    let file = files[0].0.clone();
    e.edit(&file, &format!("{lib}pub struct Fresh;\npub fn second() -> u8 {{\n    let made = made::start();\n    made.size\n}}\n"));
    let hover = e.ask("textDocument/hover", &file, "let |made", json!({}));
    assert!(hover["result"]["contents"]["value"].as_str().is_some_and(|shown| shown.contains("let made: Made")), "{hover}");
    let uses = e.ask("textDocument/references", &file, "made::|start();", json!({ "context": { "includeDeclaration": true } }));
    assert_eq!(uses["result"].as_array().map(Vec::len), Some(3), "{uses}");
}

const PIPES: &str = "#[cfg(not(elsewhere))]
#[path = \"near.rs\"]
mod imp;
#[cfg(elsewhere)]
#[path = \"far.rs\"]
mod imp;

pub struct Wrapped<T>(T);
impl<T> Wrapped<T> {
    pub fn «own.send»(&self) -> u8 {
        1
    }
}
pub trait Sends {
    fn «send»(&self) -> u8;
}
pub fn all(of: imp::Stdio) -> u8 {
    of.«own.send»()
}
";
const NEAR: &str = "use crate::Wrapped;
pub type Stdio = Wrapped<u8>;
pub struct Pipe {
    pub inner: Stdio,
}
";
const FAR: &str = "use crate::Sends;
pub struct Stdio {
    raw: u8,
}
impl Sends for Stdio {
    fn «send»(&self) -> u8 {
        self.raw
    }
}
pub struct Pipe {
    pub inner: Option<Stdio>,
}
impl Pipe {
    pub fn sent(&mut self) -> u8 {
        match self.inner.as_mut() {
            Some(inner) => inner.«send»(),
            None => 0,
        }
    }
}
pub fn one(of: Stdio) -> u8 {
    of.«send»()
}
";

/// The types there are those of its own text, and not what the index has under these paths.
#[test]
fn a_module_that_has_another_file_in_another_configuration() {
    let _lock = lock_indexer_test();
    let files = [("src/lib.rs", PIPES), ("src/near.rs", NEAR), ("src/far.rs", FAR)];
    let Some((mut e, files)) = project("ridx_module_of_another_file", &files) else { return };
    assert_renamed(&mut e, &files, ["send", "own.send"].into_iter());
    assert!(e.server.shown.is_empty(), "{:?}", e.server.shown);
}
