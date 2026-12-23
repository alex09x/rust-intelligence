/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Names written with `r#` where crates of several editions meet (issue #108): renames that reach a crate which spells the
//! name in another way, items that share one path, and a crate of edition 2015, where `async` is an ordinary name.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::editing::ident::apply_workspace_text_edits_to_content;
use crate::lsp::protocol::uri_to_path;
use serde_json::{json, Value};
use std::path::Path;

/// Edition 2021: `gen` is a name.
const OLD: &str = "\
/// The module.
pub mod gen {
    pub fn make() -> u8 { 1 }
}
/// The function.
pub fn gen() -> u8 { 2 }
/// The macro.
#[macro_export]
macro_rules! gen { () => { 3u8 } }
#[macro_export]
macro_rules! shout { ($e:expr) => { $e } }
pub trait Has { type r#use; const LEAST: u8; }
impl Has for u8 { type r#use = u16; const LEAST: u8 = 1; }
pub mod of { pub fn made() -> u8 { 4 } }
pub struct Held {
    /// Its type.
    pub r#type: u8,
}
";
/// Edition 2024: `gen` is a keyword.
const NEW: &str = "\
use old::r#gen as other;
use old::{of::made, shout as loud, Has, Held};
pub fn run(shout: u8, held: &Held) -> u8 {
    let r#type: <u8 as Has>::r#use = 1;
    let called = loud!(shout);
    let third = (other(), other!(), other::make());
    made() + called + r#type as u8 + <u8 as Has>::LEAST + held.r#type + third.0
}
pub mod own {
    pub fn r#gen() -> u8 { 5 }
}
";
/// Edition 2015: `async`, `await` and `dyn` are names.
const FIRST: &str = "\
pub struct Made { pub async: u8 }
/// Waits.
pub fn await(dyn: u8) -> u8 { dyn }
pub fn run(made: &Made) -> u8 {
    let async = made.async;
    await(async)
}
";

/// The lines that the edits of `answer` change, each with its crate, as they are then.
fn changed(answer: &Value) -> Vec<String> {
    let edits = answer["result"]["changes"].as_object().unwrap_or_else(|| panic!("{answer}"));
    let mut changed = Vec::new();
    for (uri, edits) in edits {
        let file = uri_to_path(uri);
        let before = fs::read_to_string(&file).unwrap();
        let after = apply_workspace_text_edits_to_content(&before, edits.as_array().unwrap()).unwrap();
        // `old` of `old/src/lib.rs`.
        let krate = Path::new(&file).iter().rev().nth(2).unwrap().to_str().unwrap();
        let lines = after.lines().zip(before.lines()).filter(|(after, before)| after != before);
        changed.extend(lines.map(|(after, _)| format!("{krate}: {}", after.trim())));
    }
    changed
}

#[test]
fn test_names_are_the_same_items_in_crates_of_all_editions() {
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_raw_name_edits");
    let ws = fs::canonicalize(&dir.0).unwrap().join("ws");
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"old\", \"new\", \"first\"]\nresolver = \"2\"\n");
    for (krate, edition, text, needs) in [("old", "2021", OLD, ""), ("new", "2024", NEW, "old = { path = \"../old\" }\n"), ("first", "2015", FIRST, "")] {
        write(&ws, &format!("{krate}/Cargo.toml"), &format!("[package]\nname = \"{krate}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n[dependencies]\n{needs}"));
        write(&ws, &format!("{krate}/src/lib.rs"), text);
    }
    let lock = lock_indexer_test();
    try_run_indexing(index_opts(&ws, &dir.0.join("cas"), &driver)).expect("index");
    drop(lock);
    let mut server = Server::start(&ws);
    let file = |krate: &str| ws.join(krate).join("src/lib.rs");
    let [old, new, first] = ["old", "new", "first"].map(|krate| server.open(&file(krate)));
    let mut ask = |method: &str, (uri, text): (&str, &str), mark: &str, more: Value| {
        let (line, character) = place(text, mark);
        let mut params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
        params.as_object_mut().unwrap().extend(more.as_object().cloned().unwrap_or_default());
        server.send(json!({ "method": format!("textDocument/{method}"), "params": params }))
    };
    let (old, new, first) = ((&*old, OLD), (&*new, NEW), (&*first, FIRST));

    // A new name is spelled for the edition of each file.
    let mut rename = |at, mark: &str, name: &str| changed(&ask("rename", at, mark, json!({ "newName": name })));
    let of_gen = [
        "new: use old::{of::r#gen, shout as loud, Has, Held};",
        "new: r#gen() + called + r#type as u8 + <u8 as Has>::LEAST + held.r#type + third.0",
        "old: pub mod of { pub fn gen() -> u8 { 4 } }",
    ];
    assert_eq!(rename(new, "|made() +", "gen"), of_gen);
    assert_eq!(rename(old, "fn |made", "gen"), of_gen);
    // The trait of a type written `<T as Trait>::Item`.
    let of_owns = [
        "new: use old::{of::made, shout as loud, Owns, Held};",
        "new: let r#type: <u8 as Owns>::r#use = 1;",
        "new: made() + called + r#type as u8 + <u8 as Owns>::LEAST + held.r#type + third.0",
        "old: pub trait Owns { type r#use; const LEAST: u8; }",
        "old: impl Owns for u8 { type r#use = u16; const LEAST: u8 = 1; }",
    ];
    assert_eq!(rename(old, "trait |Has", "Owns"), of_owns);
    // A macro that is called by another name, with a variable that is called as the macro is.
    assert_eq!(rename(old, "macro_rules! |shout", "yell"), ["new: use old::{of::made, yell as loud, Has, Held};", "old: macro_rules! yell { ($e:expr) => { $e } }"]);
    // `async` and `await` as names.
    assert_eq!(rename(first, "let |async", "taken"), ["first: let taken = made.async;", "first: await(taken)"]);
    assert_eq!(rename(first, "    |await(", "gone"), ["first: pub fn gone(dyn: u8) -> u8 { dyn }", "first: gone(async)"]);

    // The module, the function and the macro of one path, by what stands behind the name.
    let mut line_of = |at, mark: &str| ask("definition", at, mark, Value::Null)["result"]["range"]["start"]["line"].as_u64();
    let line = |text: &str, mark: &str| Some(u64::from(place(text, mark).0));
    assert_eq!(line_of(new, "|other()"), line(OLD, "fn |gen"));
    assert_eq!(line_of(new, "|other!()"), line(OLD, "macro_rules! |gen"));
    assert_eq!(line_of(new, "|other::make"), line(OLD, "mod |gen"));
    assert_eq!(line_of(first, "    |await("), line(FIRST, "fn |await"));
    assert_eq!(line_of(first, "made.|async"), line(FIRST, "pub |async"));

    let hover = ask("hover", first, "    |await(", Value::Null)["result"].to_string();
    assert!(hover.contains("fn await(dyn: u8) -> u8") && hover.contains("Waits."), "{hover}");
    let run = ask("prepareCallHierarchy", first, "fn |run", Value::Null)["result"][0].clone();
    let calls = server.send(json!({ "method": "callHierarchy/outgoingCalls", "params": { "item": run } }));
    assert_eq!(calls["result"][0]["to"]["name"], "await", "{calls}");

    let symbols = server.send(json!({ "method": "workspace/symbol", "params": { "query": "r#gen" } }));
    let mut found: Vec<_> =
        symbols["result"].as_array().unwrap().iter().map(|symbol| (symbol["name"].as_str().unwrap(), symbol["containerName"].as_str().unwrap_or_default())).collect();
    found.sort_unstable();
    found.dedup();
    assert_eq!(found, [("gen", "old"), ("gen", "own")]);

    // A debugger knows the variable `r#type` as `type`.
    let (row, _) = place(NEW, "let |r#type");
    let range = json!({ "start": { "line": row, "character": 0 }, "end": { "line": row, "character": 99 } });
    let values = server.send(
        json!({ "method": "textDocument/inlineValue", "params": { "textDocument": { "uri": new.0 }, "range": range, "context": { "frameId": 1, "stoppedLocation": range } } }),
    );
    let of_type = values["result"].as_array().unwrap().iter().find(|value| value["variableName"] == "type").unwrap_or_else(|| panic!("{values}"));
    assert_eq!([&of_type["range"]["start"]["character"], &of_type["range"]["end"]["character"]], [8, 14]);

    // A field keeps its docs while the file has lines that are not saved.
    let hover = server.ask("hover", &file("new"), &format!("\n{NEW}"), "held.r#|type");
    assert!(hover["contents"].to_string().contains("Its type."), "{hover}");
}
