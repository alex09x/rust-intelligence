/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The quick fix of rustc's "cannot find `Name` in this scope": with the imports it writes the text compiles.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::session::build_session_index;
use serde_json::{json, Value};

const NATIVE: &str = "\
pub mod shown {
    pub struct Shown;
    pub fn get_ready() {}
    pub trait Show {}
}
mod hidden {
    pub struct Hidden;
}
pub fn hidden() -> impl Sized {
    hidden::Hidden
}
#[macro_export]
macro_rules! sized {
    () => {};
}
";

const APP: &str = "\
/* The license. /* Of all of it. */
use of it: free. */

//! The app.
#![allow(
    dead_code
)]

mod util;
";

const TYPED: &str = "
fn typed(_: HashMap<u8, u8>) {
    helper();
    get_ready();
    sized!();
}

mod inner {
    //! Inside.
    struct Own;
    impl Show for Own {}
    fn typed(_: Shown) {}
    fn of_the_file(_: Beside, _: Kept) {
        above();
    }
}

fn above() {}

mod beside {
    pub(super) struct Beside;
    struct Kept;
}
";

/// An error of rustc as the editor sends it back.
fn diagnostic(error: &Value) -> Option<Value> {
    let error = if error["message"].is_object() { &error["message"] } else { error };
    let span = error["spans"].as_array()?.iter().find(|span| span["is_primary"] == true)?;
    let at = |line: &str, column: &str| json!({ "line": span[line].as_u64().unwrap() - 1, "character": span[column].as_u64().unwrap() - 1 });
    Some(json!({ "message": error["message"], "code": error["code"]["code"], "range": { "start": at("line_start", "column_start"), "end": at("line_end", "column_end") } }))
}

#[test]
fn an_import_offered_for_a_missing_name_compiles() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_missing_name");
    let ws = dir.0.canonicalize().unwrap().join("ws");
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"native\", \"app\"]\nresolver = \"2\"\n");
    for (name, dependencies, text) in [("native", "", NATIVE), ("app", "native1 = { package = \"native\", path = \"../native\" }\n", APP)] {
        write(&ws, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependencies}"));
        write(&ws, &format!("{name}/src/lib.rs"), text);
    }
    write(&ws, "app/src/util.rs", "pub(crate) fn helper() {}\nfn get_ready() {}\n");
    try_run_indexing(index_opts(&ws, &dir.0.join("cas"), &driver)).expect("index");
    let file = ws.join("app/src/lib.rs");
    let errors = |text: &str| {
        let session = build_session_index(&ws, &ws.join("target/ridx/sessions/1-1"), &[(file.clone(), text.to_string())]).expect("session");
        // The library and its tests are two compiles of the file, with the same errors.
        let is_error = |d: &Value| d["code"].is_string() || d["message"].as_str().unwrap().contains("cannot find");
        let mut found: Vec<Value> = Vec::new();
        for diagnostic in session.report.messages.iter().filter_map(diagnostic).filter(is_error) {
            if !found.contains(&diagnostic) {
                found.push(diagnostic);
            }
        }
        found
    };

    let mut text = format!("{APP}{TYPED}");
    let missing = errors(&text);
    let mut server = Server::start(&ws);
    let uri = server.open_with(&file, &text);
    let mut titles = Vec::new();
    let mut lines = Vec::new();
    for error in &missing {
        let context = json!({ "only": ["quickfix"], "diagnostics": [error] });
        let params = json!({ "textDocument": { "uri": uri }, "range": error["range"], "context": context });
        for action in server.send(json!({ "method": "textDocument/codeAction", "params": params }))["result"].as_array().unwrap() {
            let edit = &action["edit"]["changes"][&uri][0];
            titles.push(action["title"].as_str().unwrap().to_string());
            lines.push((edit["range"]["start"]["line"].as_u64().unwrap() as usize, edit["newText"].as_str().unwrap().to_string()));
        }
    }
    titles.sort();
    let of_crate = ["crate::above", "crate::beside::Beside", "crate::util::helper"];
    let of_others = ["native1::shown::Show", "native1::shown::Shown", "native1::shown::get_ready", "native1::sized", "std::collections::HashMap"];
    assert_eq!(titles, [&of_crate[..], &of_others].concat().iter().map(|path| format!("Import `{path}`")).collect::<Vec<_>>(), "{missing:#?}");

    // Below the attribute of the file, and in the module that misses the name.
    lines.sort();
    lines.dedup();
    for (line, import) in lines.iter().rev() {
        let at = text.split_inclusive('\n').take(*line).map(str::len).sum();
        text.insert_str(at, import);
    }
    // Nothing brings in the one that is private to its module.
    let left: Vec<Value> = errors(&text).iter().map(|error| error["message"].clone()).collect();
    assert_eq!(left, ["cannot find type `Kept` in this scope"], "{text}");
}
