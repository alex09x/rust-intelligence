/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A crate with names of its own that crates have: `mod core`, `fn alloc`, `mod config` beside its dependency `config`,
//! and locals named `core`, `alloc` and `std`. Hovers, imports and actions tell them apart.

use super::completion_import_tests::offered;
use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::editing::ident::apply_workspace_text_edits_to_content;

const LIB: &str = "pub mod core;\nmod config;\nmod locals;\nmod uses;\n\n/// Gives a number of its own, twice what [`size_of`] says, [`PartialOrd`] by [`PartialOrd::partial_cmp`].\npub fn alloc(size: u32) -> u32 {\n    size + 1\n}\n";

const CORE: &str = r#"/// What turns.
pub struct Engine {
    pub size: u32,
}

impl Engine {
    pub fn new(size: u32) -> Self {
        Engine { size }
    }

    pub fn turns(&self) -> u32 {
        self.size
    }
}

pub fn run() -> u32 {
    Engine::new(1).turns()
}
"#;

const LOCALS: &str = r#"pub fn named(param: &str, alloc: usize) -> usize {
    let core = param.trim();
    let std = core.len();
    std + alloc
}

pub fn is_last(at: u64) -> bool {
    at == u64::MAX
}
"#;

const USES: &str = r#"use crate::config::Config;
use crate::core::{self, Engine};

pub fn all() -> u32 {
    let engine = core::Engine::new(1);
    engine.turns() + core::run()
}

pub fn configs() -> u32 {
    let own = crate::config::own();
    let others = ::config::Config::new(2);
    own.size + others.size + Config { size: 1 }.size
}
"#;

/// The dependency, of the edition 2018.
const CONFIG: &str = "pub struct Config {\n    pub size: u32,\n}\n\nimpl Config {\n    pub fn new(size: u32) -> Self {\n        Config { size }\n    }\n}\n\npub fn shared() {}\n\npub fn u64() -> u64 {\n    4\n}\n";

const BARE: &str = "#![no_std]\n\nextern crate alloc;\n\npub fn nothing() {}\n";

/// A server on the sample. A place in a text is where `|` stands in a part of it.
struct Asked {
    server: Server,
    root: PathBuf,
}

impl Asked {
    fn hover(&mut self, file: &str, text: &str, mark: &str) -> String {
        self.server.ask("hover", &self.root.join(file), text, mark)["contents"]["value"].as_str().unwrap_or_default().to_string()
    }

    /// The labels offered for `typed`, written into a function at the end of `text`, each with its import.
    fn typed(&mut self, file: &str, text: &str, typed: &str) -> Vec<(String, Option<String>)> {
        let text = format!("{text}\npub fn typed() {{\n    let _ = {typed};\n}}\n");
        let uri = self.server.open_with(&self.root.join(file), &text);
        let (line, character) = place(&text, &format!("let _ = {typed}|"));
        offered(&self.server.completion(&uri, line, character))
    }

    /// `text` after the action `title`; `None` when it is not offered.
    fn after(&mut self, file: &str, text: &str, mark: &str, title: &str) -> Option<String> {
        let uri = self.server.open_with(&self.root.join(file), text);
        let (line, character) = place(text, mark);
        let action = self.server.code_actions(&uri, line, character).into_iter().find(|a| a["title"] == title)?;
        apply_workspace_text_edits_to_content(text, action["edit"]["documentChanges"][0]["edits"].as_array().unwrap_or_else(|| panic!("{action}")))
    }
}

#[test]
fn names_like_those_of_crates_are_the_own_ones() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_std_names");
    let root = dir.0.canonicalize().unwrap().join("ws");
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"config\", \"bare\", \"app\"]\nresolver = \"2\"\n");
    for (name, edition, dependency) in [("config", 2018, ""), ("bare", 2021, ""), ("app", 2021, "config = { path = \"../config\" }\n")] {
        write(&root, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n\n[dependencies]\n{dependency}"));
    }
    write(&root, "config/src/lib.rs", CONFIG);
    write(&root, "bare/src/lib.rs", BARE);
    write(&root, "app/src/config.rs", "pub struct Config {\n    pub size: u32,\n}\n\npub fn own() -> Config {\n    Config { size: 3 }\n}\n");
    for (file, text) in [("lib", LIB), ("core", CORE), ("locals", LOCALS), ("uses", USES)] {
        write(&root, &format!("app/src/{file}.rs"), text);
    }
    try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");
    let mut app = Asked { server: Server::start(&root), root };

    hovers(&mut app);
    imports(&mut app);
    actions(&mut app);
}

fn hovers(app: &mut Asked) {
    const FILE: &str = "app/src/locals.rs";
    for (mark, shown) in [("let |core", "let core: &str"), ("|core.len()", "let core: &str"), ("|std + alloc", "let std: usize"), ("std + |alloc", "alloc: usize")] {
        let hover = app.hover(FILE, LOCALS, mark);
        assert!(hover.starts_with(&format!("```rust\n{shown}\n```")), "{mark}: {hover}");
    }
    // Not the function of `config`.
    let primitive = app.server.ask("definition", &app.root.join(FILE), LOCALS, "|u64::MAX");
    assert!(primitive["uri"].as_str().is_some_and(|uri| uri.ends_with("/primitive_docs.rs")), "{primitive}");
    let docs = app.hover("app/src/lib.rs", LIB, "pub fn |alloc");
    assert!(docs.contains("[`size_of`](https://doc.rust-lang.org/") && docs.contains("/mem/fn.size_of.html)"), "{docs}");
    // A trait and its derive macro at one path: the trait is meant, and it has the method.
    assert!(docs.contains("/cmp/trait.PartialOrd.html)") && docs.contains("/cmp/trait.PartialOrd.html#tymethod.partial_cmp)"), "{docs}");

    // Through `use crate::core::{self, …}` in text typed since.
    let typed = USES.replace("    engine.turns()", "    let other = core::Engine::new(3);\n    other.tur;\n    engine.turns()");
    let members = app.server.ask("completion", &app.root.join("app/src/uses.rs"), &typed, "other.tur|;");
    assert_eq!(offered(members["items"].as_array().unwrap()), [("turns".to_string(), None)], "{members}");
    for mark in ["let |other", "|other.tur;"] {
        let hover = app.hover("app/src/uses.rs", &typed, mark);
        assert!(hover.starts_with("```rust\nlet other: Engine\n```"), "{mark}: {hover}");
    }
}

fn imports(app: &mut Asked) {
    let import = |items: &[(String, Option<String>)], label: &str| -> Vec<String> {
        let mut uses: Vec<String> = items.iter().filter(|(l, _)| l == label).map(|(_, import)| import.clone().unwrap_or_default()).collect();
        uses.sort();
        uses
    };
    // An item of alloc is had through std, once.
    let items = app.typed("app/src/locals.rs", LOCALS, "Layou");
    assert_eq!(import(&items, "Layout"), ["use std::alloc::Layout;"], "{items:?}");
    assert_eq!(import(&app.typed("app/src/locals.rs", LOCALS, "Engin"), "Engine"), ["use crate::core::Engine;"]);

    // In a module that has no `config` the crate is had by its name, in the root it needs the `::`.
    assert_eq!(import(&app.typed("app/src/lib.rs", LIB, "Confi"), "Config"), ["use ::config::Config;", "use crate::config::Config;"]);
    assert_eq!(import(&app.typed("app/src/locals.rs", LOCALS, "Confi"), "Config"), ["use config::Config;", "use crate::config::Config;"]);
    // One `Config` is there already: an import of the other would not compile.
    assert_eq!(import(&app.typed("app/src/uses.rs", USES, "Confi"), "Config"), [""]);

    // What the prelude has is offered once and needs no `use`.
    for (typed, name) in [("asser", "assert_eq!"), ("printl", "println!"), ("Ve", "Vec"), ("dro", "drop"), ("Clon", "Clone"), ("TryInt", "TryInto")] {
        assert_eq!(import(&app.typed("app/src/locals.rs", LOCALS, typed), name), [""], "{name}");
    }
    // The trait, not the derive macro of its name: that has no use in code.
    assert_eq!(import(&app.typed("app/src/locals.rs", LOCALS, "Debu"), "Debug"), ["use std::fmt::Debug;"]);
    // The prelude is that of the edition, and core's in a crate without std.
    assert_eq!(import(&app.typed("config/src/lib.rs", CONFIG, "TryInt"), "TryInto"), ["use std::convert::TryInto;"]);
    for (typed, name, uses) in [("Ve", "Vec", ["use alloc::vec::Vec;"]), ("asser", "assert_eq!", [""]), ("Cel", "Cell", ["use core::cell::Cell;"])] {
        assert_eq!(import(&app.typed("bare/src/lib.rs", BARE, typed), name), uses, "{name}");
    }
}

fn actions(app: &mut Asked) {
    const FILE: &str = "app/src/uses.rs";
    let title = "Add explicit type";
    let own = app.after(FILE, USES, "let |own", title).expect("the type the file's `Config` is");
    assert!(own.contains("    let own: Config = crate::config::own();"), "{own}");
    assert_eq!(app.after(FILE, USES, "let |others", title), None, "the `Config` of the crate has no name here");

    let title = "Replace qualified path with use";
    let run = app.after(FILE, USES, "core::ru|n()", title).expect("a path through the module `core`");
    assert!(run.contains("use core::run;\n") && run.contains("    engine.turns() + run()"), "{run}");

    let title = "Wrap return type in Option";
    let wrapped = app.after("app/src/locals.rs", LOCALS, "pub fn |named", title).expect("beside a local `core`");
    assert!(wrapped.contains("-> ::core::option::Option<usize> {") && wrapped.contains("    ::core::option::Option::Some(std + alloc)"), "{wrapped}");
}
