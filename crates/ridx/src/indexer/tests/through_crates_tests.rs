/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! In unsaved text the types of a crate are known that only another one leads to: a function of `args` gives a type of `args_builder`, and that
//! one derefs to a type of a third crate (issue #167). The code that was indexed names none of them.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::sample::package;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use serde_json::{json, Value};
use std::path::PathBuf;

const UNPACKED: [(&str, &str, &str); 3] = [
    (
        "args",
        "args_builder",
        "pub use args_builder::Command;
pub use args_builder::parts;
/// Reads them.
pub fn parse() -> Command {
    Command::new()
}
#[macro_export]
macro_rules! args_made {
    () => {
        $crate::parse()
    };
}
",
    ),
    (
        "args_builder",
        "args_deep",
        "pub struct Command {
    pub name: String,
    inner: args_deep::Inner,
}
impl Command {
    pub fn new() -> Self {
        Command { name: String::new(), inner: args_deep::Inner }
    }
    pub fn run(&self) -> u32 {
        1
    }
}
impl std::ops::Deref for Command {
    type Target = args_deep::Inner;
    fn deref(&self) -> &args_deep::Inner {
        &self.inner
    }
}
pub mod parts {
    pub struct Part;
    impl Part {
        pub fn count(&self) -> u64 {
            3
        }
    }
    pub fn part() -> Part {
        Part
    }
}
",
    ),
    ("args_deep", "", "pub struct Inner;\nimpl Inner {\n    pub fn size(&self) -> u16 {\n        2\n    }\n}\n"),
];
const LIB: &str = "#[macro_use]\nextern crate args;\npub mod more;\npub fn typed() -> u8 {\n    1\n}\n";

struct Asked {
    server: Server,
    lib: PathBuf,
    _dir: TestDir,
}

impl Asked {
    fn new(name: &str) -> Option<Self> {
        let driver = find_driver_binary()?;
        let dir = new_test_dir(name);
        let root = dir.0.canonicalize().unwrap();
        for (name, uses, text) in UNPACKED {
            let unpacked = root.join("home/.cargo/registry/src/index.example-0").join(name);
            let uses = if uses.is_empty() { String::new() } else { format!("[dependencies]\n{uses} = {{ path = \"../{uses}\" }}\n") };
            write(&unpacked, "Cargo.toml", &package(name, &uses));
            write(&unpacked, "src/lib.rs", text);
        }
        let ws = root.join("ws");
        write(&ws, "Cargo.toml", &package("app", "[dependencies]\nargs = { path = \"../home/.cargo/registry/src/index.example-0/args\" }\n[workspace]\n"));
        write(&ws, "src/lib.rs", LIB);
        write(&ws, "src/more.rs", "");
        try_run_indexing(index_opts(&ws, &root.join("cas"), &driver)).expect("index");
        Some(Self { server: Server::start(&ws), lib: ws.join("src/lib.rs"), _dir: dir })
    }

    /// The answer about the place `|` in `body`, the body of a new function.
    fn ask(&mut self, method: &str, body: &str) -> Value {
        let marked = format!("{LIB}pub fn added() {{\n{body}\n}}\n");
        let uri = self.server.open_with(&self.lib, &marked.replace('|', ""));
        let (line, character) = place(&marked.replace('|', ""), &marked);
        let params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
        self.server.send(json!({ "method": method, "params": params }))["result"].clone()
    }

    /// The names of the items at the place, `+ use` behind those that come with an import.
    fn offered(&mut self, body: &str) -> Vec<String> {
        let answer = self.ask("textDocument/completion", body);
        let name = |item: &Value| format!("{}{}", item["label"].as_str().unwrap(), if item["additionalTextEdits"].is_null() { "" } else { " + use" });
        answer["items"].as_array().unwrap().iter().map(name).collect()
    }
}

#[test]
fn a_type_that_another_crate_hands_on_is_known_in_unsaved_text() {
    let _lock = lock_indexer_test();
    // Each question goes to a server that was asked nothing before.
    let Some(mut asked) = Asked::new("ridx_through_crates") else { return };
    let of = |asked: &mut Asked, body: &str| asked.ask("textDocument/hover", body)["contents"]["value"].as_str().unwrap_or_default().to_string();
    for (body, expected) in [
        ("    let command = args::parse();\n    let co|de = command.run();", "let code: u32"),
        ("    let command = args::parse();\n    let na|me = command.name;", "let name: String"),
        ("    let si|ze = args::parse().size();", "let size: u16"),
        ("    let ma|de = args::Command::new();", "let made: Command"),
        ("    let co|de = args_made!().run();", "let code: u32"),
    ] {
        asked.server = Server::start(asked.lib.ancestors().nth(2).unwrap());
        let hover = of(&mut asked, body);
        assert!(hover.contains(expected), "{expected} at\n{body}\nin {hover}");
    }
    asked.server = Server::start(asked.lib.ancestors().nth(2).unwrap());
    let offered = asked.offered("    let command = args::parse();\n    command.|");
    for name in ["name", "run", "size"] {
        assert!(offered.iter().any(|known| known == name), "{name} in {offered:?}");
    }
    asked.server = Server::start(asked.lib.ancestors().nth(2).unwrap());
    let offered = asked.offered("    args::Command::|");
    assert_eq!(offered[..2], ["new", "run"], "{offered:?}");
    let declared = asked.ask("textDocument/definition", "    args::parse().ru|n();");
    let declared = if declared.is_array() { &declared[0] } else { &declared };
    assert!(declared["uri"].as_str().unwrap().ends_with("args_builder/src/lib.rs") && declared["range"]["start"]["line"] == 8, "{declared}");
    // An import that is new leads to a module of it, in the function and above it.
    for body in ["    use args::parts::Part;\n    let co|unt = Part.count();", "}\nuse args::parts::part;\npub fn more() {\n    let co|unt = part().count();"] {
        asked.server = Server::start(asked.lib.ancestors().nth(2).unwrap());
        let hover = of(&mut asked, body);
        assert!(hover.contains("let count: u64"), "in\n{body}\n{hover}");
    }
    // The function of another edited file gives it.
    asked.server = Server::start(asked.lib.ancestors().nth(2).unwrap());
    asked.server.open_with(&asked.lib.with_file_name("more.rs"), "pub fn made() -> args::parts::Part {\n    args::parts::part()\n}\n");
    let hover = of(&mut asked, "    let co|unt = more::made().count();");
    assert!(hover.contains("let count: u64"), "{hover}");
    // The macros of a library that `#[macro_use]` brings in need no import.
    let offered = asked.offered("    args_ma|");
    assert!(offered.iter().any(|name| name == "args_made!"), "{offered:?}");
}
