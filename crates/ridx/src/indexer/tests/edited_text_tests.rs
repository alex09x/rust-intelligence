/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Hover, hints and completion in a text that is being edited, asked of one server edit after edit: what it knows of one text
//! must not answer for the next (issue #139).

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use serde_json::{json, Value};
use std::path::Path;

const OTHER: &str = "pub struct Far {\n    pub other: u32,\n}\n";

const LIB: &str = r#"pub mod other;
use other::Far;

pub struct Wrap<T>(pub T);

impl<T> Wrap<T> {
    pub fn map<U>(self, change: fn(T) -> U) -> Wrap<U> {
        Wrap(change(self.0))
    }
}

#[macro_export]
macro_rules! show {
    ($($value:expr),*) => {
        $(let _ = &$value;)*
    };
}

pub struct Near {
    pub one: u8,
}

impl Near {
    pub fn twice(&self) -> u16 {
        u16::from(self.one) * 2
    }
}

pub mod inner {
    pub struct Deep {
        pub deep: i8,
    }
}
"#;

/// Typed below a function that is being edited.
const BELOW: &str = r#"
pub fn below(near: Near, far: Far, wrap: Wrap<u8>, more: Wrap<i64>) {
    let x = near.twice();
    let y = far.other;
    let z = wrap.map(|v| v);
    show!(near.one, more.map(|w| w).0);
    near.
}

mod late {
    use super::*;
    fn deeper(deep: inner::Deep) {
        let d = deep.deep;
    }
}
"#;

/// The fields and inherent methods in a completion list.
fn members(answer: &Value) -> Vec<&str> {
    let of_kind = answer["items"].as_array().unwrap().iter().filter(|item| matches!(item["kind"].as_u64(), Some(2 | 5)));
    let mut labels: Vec<&str> = of_kind.filter_map(|item| item["label"].as_str()).filter(|label| !label.contains("(as ")).collect();
    labels.sort();
    labels
}

/// The labels of the type hints on the line of `mark`.
fn type_hints(server: &mut Server, file: &Path, text: &str, mark: &str) -> Vec<String> {
    let uri = server.open_with(file, text);
    let line = place(text, mark).0;
    let range = json!({ "start": { "line": line, "character": 0 }, "end": { "line": line + 1, "character": 0 } });
    let hints = server.send(json!({ "method": "textDocument/inlayHint", "params": { "textDocument": { "uri": uri }, "range": range } }));
    let of_line = hints["result"].as_array().unwrap().iter().filter(|hint| hint["kind"] == 1 && hint["position"]["line"] == line);
    of_line.map(|hint| hint["label"].as_str().unwrap().to_string()).collect()
}

#[test]
fn each_text_is_answered_as_it_reads() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_edited_text");
    let root = dir.0.canonicalize().unwrap().join("ws");
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n");
    write(&root, "app/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    for (file, text) in [("app/src/lib.rs", LIB), ("app/src/other.rs", OTHER)] {
        write(&root, file, text);
    }
    try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");

    let server = &mut Server::start(&root);
    edits_above_and_inside(server, &root.join("app/src/lib.rs"));
    a_dot_in_front_of_a_member(server, &root.join("app/src/lib.rs"));
    a_type_typed_in_another_file(server, &root);
}

fn edits_above_and_inside(server: &mut Server, file: &Path) {
    let text = |above: &str, below: &str| format!("{LIB}\npub fn above() {{ {above} }}\n{below}");
    let texts = [
        text("", BELOW),
        text("let q = 1;", BELOW),
        text("let q = (1, [2, 3], 4); let r = q;", BELOW),
        text("", &BELOW.replace("    let y", "\n\n    let y")),
        text("", &BELOW.replace("    let y", "    // why not\n    let y")),
        text("", &BELOW.replace("= ", "=    ").replace(", ", ",  ")),
        // Another item, and an edit in a body above it.
        text("", BELOW).replace("pub struct Near", "pub struct Added {\n    pub one: i64,\n}\n\npub struct Near"),
        text("let q = 1;\n\n", BELOW).replace("pub struct Near", "pub struct Added {\n    pub one: i64,\n}\n\npub struct Near"),
        text("let q = [1, 2];", BELOW).replace("pub mod inner", "pub mod first {\n    pub struct Deep;\n}\n\npub mod inner"),
    ];
    for text in texts {
        for (mark, expected) in [("let |x", "let x: u16"), ("let |y", "let y: u32"), ("let |z", "let z: Wrap<u8>"), ("let |d", "let d: i8")] {
            let hover = server.ask("hover", file, &text, mark);
            assert!(hover["contents"]["value"].as_str().is_some_and(|value| value.contains(expected)), "{mark}: {hover} in\n{text}");
        }
        for (mark, expected) in [("|let x", vec![": u16"]), ("|let z", vec![": Wrap<u8>", ": u8"]), ("|show!", vec![": i64"])] {
            assert_eq!(type_hints(server, file, &text, mark), expected, "{mark} in\n{text}");
        }
        assert_eq!(members(&server.ask("completion", file, &text, "near.|\n}")), ["one", "twice"], "in\n{text}");
    }
}

fn a_dot_in_front_of_a_member(server: &mut Server, file: &Path) {
    let lines =
        ["near..twice();", "(near..twice());", "return near..twice();", "let w = 1 + near..twice();", "show!(near..twice());", "if near..twice() > 1 {}", "near.\n    .twice();"];
    for line in lines {
        let text = format!("{LIB}{}", BELOW.replace("    near.\n}", &format!("    {line}\n}}")));
        assert_eq!(members(&server.ask("completion", file, &text, &line.replacen("near.", "near.|", 1))), ["one", "twice"], "{line}");
    }
}

fn a_type_typed_in_another_file(server: &mut Server, root: &Path) {
    server.open_with(&root.join("app/src/other.rs"), &format!("pub struct Fresh {{\n    pub fresh: i64,\n}}\n\n{OTHER}"));
    let (file, text) = (root.join("app/src/lib.rs"), format!("{LIB}\npub fn fresh(fresh: other::Fresh, far: Far) {{\n    let f = fresh;\n    let o = far.other;\n}}\n"));
    for (mark, expected) in [("let |f", "let f: Fresh"), ("let |o", "let o: u32")] {
        let hover = server.ask("hover", &file, &text, mark);
        assert!(hover["contents"]["value"].as_str().is_some_and(|value| value.contains(expected)), "{mark}: {hover}");
    }
}
