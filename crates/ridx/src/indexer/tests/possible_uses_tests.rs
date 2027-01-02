/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What is told beside an answer that can be short of places: those in crates without an index whose text does not tell what the name is there.

use super::asked_workspace::{package, Workspace};
use super::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const BROKEN: &str = "pub fn broken() -> u8 {\n    \"text\"\n}\n";
const BASE: &str = "pub struct Thing {
    pub size: u8,
}
impl Thing {
    pub fn new() -> Self {
        Self { size: 0 }
    }
    pub fn step(&self) {}
}
pub trait Port {}
pub fn target() {}
pub trait Lone {}
";
const ABOVE: &str = "use base::{Port, Thing};
use std::collections::HashMap;
pub struct Mine;
impl Port for Mine {}
pub fn typed(t: Thing) -> u8 {
    base::target();
    t.step();
    t.size
}
pub fn made() {
    Thing::new();
    Vec::<u8>::new();
    String::new();
    HashMap::<u8, u8>::new();
    outside::Thing::new();
}
module!(made_by_macro);
extern crate proc_macro;
mod inside {
    use super::*;
    pub fn others() {
        HashMap::<u8, u8>::new();
        proc_macro::TokenStream::new();
    }
    /// A field that is named like a method, a method like a field, and a variable like both.
    pub struct Alike {
        pub step: u8,
    }
    impl Alike {
        pub fn size(&self) -> String {
            let (new, size) = (self.step, 2);
            format!(\"{new}{size}\")
        }
    }
    pub fn alike(a: Alike) -> (u8, String) {
        (a.step, a.size())
    }
}
";
/// The call of a macro names this module, and no text says that it is one.
const BY_MACRO: &str = "pub struct Other;
impl base::Port for Other {}
fn inner() {
    base::target();
}
impl Other {
    fn other() -> Self {
        Self
    }
}
impl base::Lone for Other {}
";
/// It cannot have anything of the library.
const APART: &str = "pub struct Own {
    size: u8,
}
pub fn apart(own: Own) -> u8 {
    broken::broken();
    own.step();
    own.size
}
";

fn workspace(name: &str) -> Option<Workspace> {
    let of = |folder: &str| format!("{folder} = {{ path = \"../{folder}\" }}\n");
    let packages = [
        ("broken", String::new(), BROKEN),
        ("base", String::new(), BASE),
        ("above", format!("[dependencies]\n{}{}", of("broken"), of("base")), ABOVE),
        ("apart", format!("[dependencies]\n{}", of("broken")), APART),
    ];
    let mut texts: BTreeMap<String, String> = packages.iter().map(|(folder, rest, _)| (format!("{folder}/Cargo.toml"), package(folder, rest))).collect();
    texts.extend(packages.iter().map(|(folder, _, text)| (format!("{folder}/src/lib.rs"), text.to_string())));
    texts.insert("above/src/made_by_macro.rs".to_string(), BY_MACRO.to_string());
    texts.insert("Cargo.toml".to_string(), "[workspace]\nresolver = \"2\"\nmembers = [\"broken\", \"base\", \"above\", \"apart\"]\n".to_string());
    Workspace::new(name, texts)
}

const LIB: &str = "base/src/lib.rs";

/// What the client was to show since the last time.
fn shown(ws: &mut Workspace) -> Vec<String> {
    std::mem::take(&mut ws.server.shown)
}

fn message(what: &str, name: &str, places: &str) -> Vec<String> {
    vec![format!(
        "{what} may be incomplete. There is no index of the code, and `{name}` may be the same there: {places}. Targets without an index: `above` of above, the unit tests of `above` of above. They need `broken`, which was not compiled."
    )]
}

#[test]
fn places_that_no_text_tells_are_named_beside_the_answer() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace("ridx_possible_uses") else { return };
    assert_eq!(ws.at("references", LIB, "pub |size"), ["base/src/lib.rs:2:9", "base/src/lib.rs:6:16"]);
    assert_eq!(shown(&mut ws), message("The references", "size", "above/src/lib.rs:8"));
    assert_eq!(ws.at("references", LIB, "pub fn |step"), ["base/src/lib.rs:8:12"]);
    assert_eq!(shown(&mut ws), message("The references", "step", "above/src/lib.rs:7"));
    // The names of the standard library are others.
    assert_eq!(ws.at("references", LIB, "pub fn |new"), ["above/src/lib.rs:11:12", "base/src/lib.rs:5:12"]);
    assert_eq!(shown(&mut ws), message("The references", "new", "above/src/lib.rs:15"));
    // `Self` of another type is none of this one.
    ws.ask("references", LIB, "pub struct |Thing");
    assert_eq!(shown(&mut ws), message("The references", "Thing", "above/src/lib.rs:15"));
}

#[test]
fn a_file_that_no_text_names_has_possible_places() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace("ridx_possible_files") else { return };
    assert_eq!(ws.at("references", LIB, "pub fn |target"), ["above/src/lib.rs:6:11", "base/src/lib.rs:11:8"]);
    assert_eq!(shown(&mut ws), message("The references", "target", "above/src/made_by_macro.rs:4"));
    assert_eq!(ws.callers(LIB, "pub fn |target"), ["typed"]);
    assert_eq!(shown(&mut ws), message("The incoming calls", "target", "above/src/made_by_macro.rs:4"));
    assert_eq!(ws.at("implementation", LIB, "pub trait |Port"), ["above/src/lib.rs:4:15"]);
    assert_eq!(shown(&mut ws), message("The implementations", "Port", "above/src/made_by_macro.rs:2"));
    assert_eq!(ws.at("implementation", LIB, "pub trait |Lone"), Vec::<String>::new());
    assert_eq!(shown(&mut ws), message("The implementations", "Lone", "above/src/made_by_macro.rs:11"));
}

fn possible(ws: &mut Workspace) -> Value {
    ws.server.possible_places()
}

/// A client that shows no messages can ask.
#[test]
fn the_possible_places_of_the_last_answer_are_in_the_status() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace("ridx_possible_status") else { return };
    assert_eq!(possible(&mut ws), Value::Null);
    ws.ask("references", LIB, "pub |size");
    let at = json!({ "start": { "line": 7, "character": 6 }, "end": { "line": 7, "character": 10 } });
    let expected = json!({ "method": "textDocument/references", "name": "size", "count": 1, "places": [{ "uri": ws.uri("above/src/lib.rs"), "range": at }] });
    assert_eq!(possible(&mut ws), expected);
    // Another question does not change it, one of these does.
    ws.ask("hover", LIB, "pub |size");
    ws.ask("documentHighlight", LIB, "pub |size");
    assert_eq!(possible(&mut ws), expected);
    ws.ask("references", LIB, "Self { |size");
    assert_eq!(possible(&mut ws), expected);
    shown(&mut ws);
    ws.ask("references", "apart/src/lib.rs", "|own.step");
    assert_eq!((possible(&mut ws), shown(&mut ws)), (Value::Null, vec![]));
}

/// Nothing is missing once every crate is compiled.
#[test]
fn nothing_is_told_when_all_crates_have_an_index() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace("ridx_possible_none") else { return };
    let text = ABOVE.replace("    outside::Thing::new();\n", "").replace("module!(made_by_macro);\n", "");
    ws.write("above/src/lib.rs", &text);
    ws.write("apart/src/lib.rs", &APART.replace("    own.step();\n", ""));
    ws.write("broken/src/lib.rs", "pub fn broken() -> u8 {\n    1\n}\n");
    ws.index();
    assert_eq!(ws.at("references", LIB, "pub |size"), ["above/src/lib.rs:8:7", "base/src/lib.rs:2:9", "base/src/lib.rs:6:16"]);
    ws.at("implementation", LIB, "pub trait |Port");
    ws.callers(LIB, "pub fn |step");
    assert_eq!((possible(&mut ws), shown(&mut ws)), (Value::Null, vec![]));
}

/// A crate that keeps its last index has places that are newer.
#[test]
fn new_code_of_a_crate_with_an_old_index_has_possible_places() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace("ridx_possible_old") else { return };
    let above = "pub fn above() -> u8 {\n    broken::broken()\n}\n";
    std::fs::remove_file(ws.root.join("above/src/made_by_macro.rs")).unwrap();
    ws.write("above/Cargo.toml", &package("above", "[dependencies]\nbroken = { path = \"../broken\" }\n"));
    ws.write("above/src/lib.rs", above);
    ws.write("apart/src/lib.rs", "pub fn apart() {}\n");
    ws.write("broken/src/lib.rs", "pub fn broken() -> u8 {\n    1\n}\n");
    ws.index();
    ws.write("broken/src/lib.rs", BROKEN);
    ws.write("above/Cargo.toml", &package("above", "[dependencies]\nbroken = { path = \"../broken\" }\nbase = { path = \"../base\" }\n"));
    ws.write("above/src/lib.rs", &format!("{above}pub fn typed(t: base::Thing) -> u8 {{\n    t.size\n}}\n"));
    assert_eq!(ws.at("references", LIB, "pub |size"), ["base/src/lib.rs:2:9", "base/src/lib.rs:6:16"]);
    assert_eq!(shown(&mut ws), ["The references may be incomplete. The index has an older text of the code, and `size` may be the same there: above/src/lib.rs:5."]);
}
