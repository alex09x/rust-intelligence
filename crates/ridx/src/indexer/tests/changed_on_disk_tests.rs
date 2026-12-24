/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Files whose text on disk is not the one that the index was made from: saved with an error that stops the parser, or changed
//! while nothing was indexed (issue #141). What is new in them is known as if it were typed.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::protocol::path_to_uri;
use serde_json::{json, Value};
use std::path::Path;

const LIB: &str = "pub mod other;\n\npub struct First {\n    pub one: u8,\n}\n\npub fn above(first: First) -> u8 {\n    let near = first.one;\n    near\n}\n";
const OTHER: &str = "pub struct Far {\n    pub far: u32,\n}\n\npub fn of_far(far: Far) -> u32 {\n    let held = far.far;\n    held\n}\n";

/// New names in front of what the index has.
const NEW_LIB: &str = "pub struct Added {\n    pub val: u64,\n}\n\npub fn use_added(added: Added) -> u64 {\n    let given = added.val;\n    given\n}\n\n";
const NEW_OTHER: &str =
    "pub struct Fresh {\n    pub fresh: i64,\n}\n\nimpl Fresh {\n    pub fn made(&self) -> i16 {\n        let made = self.fresh;\n        made as i16\n    }\n}\n\n";

/// The type hover shows for the variable at `mark`.
fn hover(server: &mut Server, file: &Path, text: &str, mark: &str) -> Option<String> {
    let ((line, character), uri) = (place(text, mark), path_to_uri(file.to_str().unwrap()));
    let params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
    let answer = server.send(json!({ "method": "textDocument/hover", "params": params }))["result"].clone();
    let shown = answer["contents"]["value"].as_str()?.lines().find(|line| line.starts_with("let "))?.to_string();
    Some(shown.split_once(": ").map_or(shown.clone(), |(_, ty)| ty.to_string()))
}

fn labels(answer: &Value, kinds: &[u64]) -> Vec<String> {
    let items = answer["items"].as_array().unwrap().iter().filter(|item| kinds.contains(&item["kind"].as_u64().unwrap_or(0)));
    let mut labels: Vec<String> = items.filter_map(|item| item["label"].as_str()).filter(|label| !label.contains("(as ")).map(str::to_string).collect();
    labels.sort();
    labels
}

#[test]
fn what_is_new_on_disk_is_known_before_it_is_indexed() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_changed_on_disk");
    let root = dir.0.canonicalize().unwrap().join("ws");
    write(&root, "Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&root, "src/lib.rs", LIB);
    write(&root, "src/other.rs", OTHER);
    try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");
    let (lib, other, fresh) = (root.join("src/lib.rs"), root.join("src/other.rs"), root.join("src/fresh.rs"));

    // A server that ran before the files changed, and one that starts after it.
    let mut running = Server::start(&root);
    assert_eq!(hover(&mut running, &other, OTHER, "let |held").as_deref(), Some("u32"));
    let uri = running.open(&lib);
    assert_eq!(hover(&mut running, &lib, LIB, "let |near").as_deref(), Some("u8"));
    running.notify(json!({ "method": "textDocument/didClose", "params": { "textDocument": { "uri": uri } } }));

    // The last function has no end.
    let on_disk = format!("{NEW_LIB}{LIB}pub fn broken(n: u8) -> u8 {{\n    n\n");
    let other_on_disk = format!("{NEW_OTHER}{OTHER}");
    write(&root, "src/lib.rs", &on_disk);
    write(&root, "src/other.rs", &other_on_disk);
    let changed = [&lib, &other].map(|file| json!({ "uri": path_to_uri(file.to_str().unwrap()), "type": 2 }));
    running.notify(json!({ "method": "workspace/didChangeWatchedFiles", "params": { "changes": changed } }));

    for (what, server) in [("running", &mut running), ("started later", &mut Server::start(&root))] {
        // Neither file is open.
        for (file, text, mark, expected) in
            [(&lib, &on_disk, "let |given", "u64"), (&lib, &on_disk, "let |near", "u8"), (&other, &other_on_disk, "let |made", "i64"), (&other, &other_on_disk, "let |held", "u32")]
        {
            assert_eq!(hover(server, file, text, mark).as_deref(), Some(expected), "{what}: {mark}");
        }
        // Another text typed in one of them.
        let body = "    let whole = Added { val: 1 };\n    let part = whole.val;\n    Fresh;\n    given\n";
        let typed = format!("use other::Fresh;\n{}", on_disk.replace("    given\n", body));
        server.open_with(&lib, &typed);
        for (mark, expected) in [("let |given", "u64"), ("let |part", "u64"), ("let |near", "u8")] {
            assert_eq!(hover(server, &lib, &typed, mark).as_deref(), Some(expected), "{what}, typed: {mark}");
        }
        assert_eq!(labels(&server.ask("completion", &lib, &typed, "whole.|val"), &[2, 5]), ["val"], "{what}");
        assert_eq!(labels(&server.ask("completion", &lib, &typed, "    Fres|h;"), &[22]), ["Fresh"], "{what}");
        // A module that was added with its file, which was open before it was saved.
        assert!(server.ask("completion", &fresh, "pub struct New;\nfn part() {\n    New;\n}\n", "    Ne|w;")["items"].is_array(), "{what}");
        let uri = path_to_uri(fresh.to_str().unwrap());
        server.notify(json!({ "method": "textDocument/didClose", "params": { "textDocument": { "uri": uri } } }));
        write(&root, "src/fresh.rs", "pub struct Newest {\n    pub newest: char,\n}\n");
        server.notify(json!({ "method": "workspace/didChangeWatchedFiles", "params": { "changes": [{ "uri": path_to_uri(fresh.to_str().unwrap()), "type": 1 }] } }));
        let declared = format!("use fresh::Newest;\n{}", typed.replace("pub mod other;", "pub mod fresh;\npub mod other;").replace("    Fresh;\n", "    Newest;\n"));
        assert_eq!(labels(&server.ask("completion", &lib, &declared, "    Newes|t;"), &[22]), ["Newest"], "{what}");
        std::fs::remove_file(&fresh).unwrap();
        server.notify(json!({ "method": "textDocument/didClose", "params": { "textDocument": { "uri": path_to_uri(lib.to_str().unwrap()) } } }));
        assert_eq!(hover(server, &lib, &on_disk, "let |given").as_deref(), Some("u64"), "{what}, closed again");
    }
}
