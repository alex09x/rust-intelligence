/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The macros and crates that a name typed somewhere can stand for: those that are seen from there, and by which `use` the others.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::protocol::path_to_uri;
use serde_json::{json, Value};
use std::path::PathBuf;

const LIB: &str = include_str!("seen_macros/lib.txt");
const MACROS: &str = "macro_rules! make_used { () => { 1u8 }; }\n#[macro_use]\nmod deeper {\n    macro_rules! make_deeper { () => { 1u8 }; }\n}\nmod closed {\n    macro_rules! make_closed { () => { 1u8 }; }\n}\n#[macro_export]\nmacro_rules! make_far_out { () => { 1u8 }; }\n";
/// Files hand on their macros also so.
const INSIDE: &str = "#![macro_use]\nmacro_rules! make_inside { () => { 1u8 }; }\n";
/// Also those of a module in them.
const HANDING: &str = "#![macro_use]\n#[macro_use]\nmod handed;\n";
const HANDED: &str = "macro_rules! hand_over { () => { 1u8 }; }\n";
/// A file that is not compiled.
const LEFT_OUT: &str = "macro_rules! make_left { () => { 1u8 }; }\nfn left() {}\n";
const USER: &str = "pub fn user() -> u8 {\n    1\n}\n";
/// One that has the import already that is asked about.
const DERIVING: &str = "use tokens::Made;\n#[derive(Made)]\nstruct Deriving;\n";
const ONE: &str = "pub use std::mem::take as other_take;\n#[macro_export]\nmacro_rules! make_one { () => { 1u8 }; }\nmod far {\n    #[macro_export]\n    macro_rules! make_far { () => { 1u8 }; }\n}\npub mod kept {\n    macro_rules! make_hidden { () => { 1u8 }; }\n    pub enum Kind { A }\n}\n";
const PROCEDURAL: &str = "use proc_macro::TokenStream;\n#[proc_macro]\npub fn make_call(input: TokenStream) -> TokenStream { input }\n#[proc_macro_attribute]\npub fn make_attribute(_: TokenStream, item: TokenStream) -> TokenStream { item }\n#[proc_macro_derive(Made)]\npub fn derive_made(_: TokenStream) -> TokenStream { TokenStream::new() }\n";

struct Asked {
    server: Server,
    root: PathBuf,
    _dir: TestDir,
}

/// The names that are offered at a place: those that can be written there as they are, and those that come with a `use`, each with
/// its path.
#[derive(Debug, PartialEq, Eq)]
struct Offered {
    seen: String,
    by_use: String,
}

impl Asked {
    fn start() -> Option<Self> {
        let driver = find_driver_binary()?;
        let dir = new_test_dir("ridx_seen_macros");
        let root = dir.0.canonicalize().unwrap().join("ws");
        write(&root, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"one\", \"tokens\", \"old\", \"bare\"]\nresolver = \"2\"\n");
        let both = "one = { path = \"../one\" }\ntokens = { path = \"../tokens\" }\n";
        for (name, edition, rest) in [("app", 2021, both), ("one", 2021, ""), ("tokens", 2021, "\n[lib]\nproc-macro = true\n"), ("old", 2015, both), ("bare", 2021, both)] {
            write(&root, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n\n[dependencies]\n{rest}"));
        }
        for (file, text) in [
            ("app/src/lib.rs", LIB),
            ("app/src/macros.rs", MACROS),
            ("app/src/inside.rs", INSIDE),
            ("app/src/handing.rs", HANDING),
            ("app/src/handing/handed.rs", HANDED),
            ("app/src/left_out.rs", LEFT_OUT),
            ("app/src/deriving.rs", DERIVING),
            ("app/src/user.rs", USER),
            ("one/src/lib.rs", ONE),
            ("tokens/src/lib.rs", PROCEDURAL),
            ("old/src/lib.rs", "extern crate one;\nmod user;\nmod deep {}\n"),
            ("old/src/user.rs", USER),
            ("bare/src/lib.rs", "#![no_std]\nmod user;\n"),
            ("bare/src/user.rs", USER),
        ] {
            write(&root, file, text);
        }
        try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");
        Some(Self { server: Server::start(&root), root, _dir: dir })
    }

    /// Opens `others` with their texts, asks `question` about `file` with `text` at `¦` in it, and closes them all.
    fn ask(&mut self, others: &[(&str, String)], file: &str, text: &str, question: impl Fn(&mut Server, &str, u32, u32) -> Value) -> Value {
        for (other, text) in others {
            self.server.open_with(&self.root.join(other), text);
        }
        let at = text.find('¦').unwrap_or_else(|| panic!("no place in {text}"));
        let (line, column) = (text[..at].matches('\n').count(), at - text[..at].rfind('\n').map_or(0, |end| end + 1));
        let uri = self.server.open_with(&self.root.join(file), &text.replace('¦', ""));
        let answer = question(&mut self.server, &uri, line as u32, column as u32);
        for file in others.iter().map(|(file, _)| *file).chain([file]) {
            self.server.notify(json!({ "method": "textDocument/didClose", "params": { "textDocument": { "uri": path_to_uri(self.root.join(file).to_str().unwrap()) } } }));
        }
        answer
    }

    /// What is offered for the name that is typed before `¦`, keywords left out.
    fn offered(&mut self, others: &[(&str, String)], file: &str, text: &str) -> Offered {
        let at = text.find('¦').unwrap();
        let typed = &text[text[..at].rfind(|c: char| !c.is_alphanumeric() && c != '_').map_or(0, |i| i + 1)..at];
        let items = self.ask(others, file, text, |server, uri, line, column| Value::Array(server.completion(uri, line, column)));
        let names = |has_use: bool| {
            let items = items.as_array().unwrap().iter().filter(|item| item["kind"] != 14 && item.get("additionalTextEdits").is_some() == has_use);
            let shown = |item: &Value| format!("{} {}", item["label"].as_str().unwrap(), item["data"]["imports"][0]["full_import_path"].as_str().unwrap_or_default());
            let mut names: Vec<String> = items.map(shown).filter(|name| name.starts_with(typed)).map(|name| name.trim().to_string()).collect();
            names.sort();
            names.join(", ")
        };
        Offered { seen: names(false), by_use: names(true) }
    }

    fn seen(&mut self, file: &str, text: &str) -> String {
        self.offered(&[], file, text).seen
    }

    /// What hover shows at `¦`, its first line of code.
    fn hover(&mut self, others: &[(&str, String)], file: &str, text: &str) -> String {
        let place = |uri: &str, line, column| json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": column } });
        let hover = self.ask(others, file, text, |server, uri, line, column| server.send(json!({ "method": "textDocument/hover", "params": place(uri, line, column) })));
        hover["result"]["contents"]["value"].as_str().unwrap_or_default().lines().nth(1).unwrap_or_default().to_string()
    }
}

/// [`LIB`] with `new` for `old`, a part of it.
fn lib(old: &str, new: &str) -> String {
    assert_eq!(LIB.matches(old).count(), 1, "{old}");
    LIB.replace(old, new)
}

/// What a module below `mod user;` sees, and what the file `user` does.
const FROM_ALL: &str = "make_deeper!, make_far!, make_far_out!, make_inside!, make_late!, make_made!, make_maker!, make_one!, make_top!, make_used!";
const FROM_USER: &str = "make_deeper!, make_far!, make_far_out!, make_inside!, make_one!, make_top!, make_used!";
const TYPED: &str = "fn t() {\n    make¦\n}\n";

/// `names` with `more` among them.
fn with(names: &str, more: &str) -> String {
    let mut all: Vec<&str> = names.split(", ").chain(more.split(", ")).collect();
    all.sort_unstable();
    all.join(", ")
}

#[test]
fn macros_and_crates_are_offered_where_they_can_be_named() {
    let _lock = lock_indexer_test();
    let Some(mut asked) = Asked::start() else { return };
    files_and_their_modules(&mut asked);
    macros_seen_by_their_place(&mut asked);
    macros_seen_while_files_are_edited(&mut asked);
    macros_with_a_path(&mut asked);
    docs_of_std(&mut asked);
    crates_by_their_names(&mut asked);
    names_in_a_use(&mut asked);
    macros_of_attributes(&mut asked);
}

/// A private function of the root of the crate is seen by its name in the root, and in no other module.
fn files_and_their_modules(asked: &mut Asked) {
    // A file that is not compiled is no module, and not the root for want of one: what is asked about the others stays right.
    asked.offered(&[], "app/src/left_out.rs", &format!("{LEFT_OUT}fn t() {{\n    bloc¦\n}}\n"));
    assert_eq!(asked.seen("app/src/user.rs", TYPED), FROM_USER);
    // Nor is one of which the root has an exported macro.
    for file in ["user", "macros"] {
        assert_eq!(asked.seen(&format!("app/src/{file}.rs"), "fn t() {\n    bloc¦\n}\n"), "", "{file}");
    }
    assert_eq!(asked.seen("app/src/lib.rs", &format!("{LIB}fn t() {{\n    bloc¦\n}}\n")), "blocks");
}

fn macros_seen_by_their_place(asked: &mut Asked) {
    // The root has the exported macros by their names also above them.
    for (what, text, expected) in [
        ("above all", lib("extern crate alloc;\n", &format!("extern crate alloc;\n{TYPED}")), "make_far!, make_far_out!, make_one!, make_out!".to_string()),
        (
            "below a module that hands on its macros",
            lib("mod inside;\n", &format!("{TYPED}mod inside;\n")),
            "make_deeper!, make_far!, make_far_out!, make_one!, make_out!, make_top!, make_used!".into(),
        ),
        ("in a module below", lib("        make_late!() +", "        make¦;\n        make_late!() +"), FROM_ALL.into()),
        ("at the end", format!("{LIB}{TYPED}"), with(FROM_ALL, "make_out!")),
        ("in a block, above", lib("fn blocks() -> u8 {\n", "fn blocks() -> u8 {\n    make¦;\n"), with(FROM_ALL, "make_out!")),
        ("in a block, below", lib("    make_block!()\n", "    make¦\n"), with(FROM_ALL, "make_block!, make_out!")),
        ("in the tests", lib("        make_test!();\n", "        make¦\n"), with(FROM_ALL, "make_out!, make_test!")),
    ] {
        assert_eq!(asked.seen("app/src/lib.rs", &text), expected, "{what} in\n{text}");
    }
    let by_use = "make_call! tokens::make_call, make_named! crate::named::make_named, make_out! crate::make_out";
    assert_eq!(asked.offered(&[], "app/src/user.rs", TYPED), Offered { seen: FROM_USER.into(), by_use: by_use.into() });
    assert_eq!(asked.seen("app/src/user.rs", &format!("use crate::named::make_named;\n{TYPED}")), with(FROM_USER, "make_named!"));
    assert_eq!(asked.seen("app/src/user.rs", &TYPED.replace("make", "hand")), "hand_over!");
    // Of the macros of a module those have a path that it names in a `use`, by their own names.
    let other = asked.offered(&[], "app/src/user.rs", &TYPED.replace("make", "other"));
    assert_eq!(other, Offered { seen: String::new(), by_use: "other_first! crate::again::other_first, other_seen crate::again::other_seen".into() });
    // Of two blocks the outer one has declared its macro, and the inner one does so below.
    let inner = lib("    make_block!()\n", "    {\n        make_blo¦;\n        macro_rules! make_block {\n            () => { 6u8 };\n        }\n    }\n");
    let declared = asked.ask(&[], "app/src/lib.rs", &inner, |server, uri, line, column| {
        let items = server.completion(uri, line, column);
        let lines = items.iter().filter(|item| item["label"].as_str().is_some_and(|label| label.starts_with("make_block")));
        lines.map(|item| item["data"]["ridxDecl"]["line"].clone()).collect()
    });
    let outer = inner[..inner.find("macro_rules! make_block").unwrap()].matches('\n').count() + 1;
    assert_eq!(declared, json!([outer]));
}

fn macros_seen_while_files_are_edited(asked: &mut Asked) {
    let new = "macro_rules! make_new { () => { 'n' }; }\n";
    let user = |text: String| [("app/src/lib.rs", text)];
    for (what, others, expected) in [
        ("a new macro", user(lib("mod deriving;", &format!("{new}mod deriving;"))), with(FROM_USER, "make_new!")),
        ("a new macro below", user(format!("{LIB}{new}")), FROM_USER.into()),
        ("a macro that is gone", user(lib("macro_rules! make_top {\n    () => { 1u8 };\n}\n", "")), FROM_USER.replace("make_top!, ", "")),
        ("a module that keeps its macros", user(lib("#[macro_use]\nmod macros;", "mod macros;")), "make_far!, make_inside!, make_one!, make_top!".into()),
        ("a new macro in a module", [("app/src/macros.rs", format!("{MACROS}{new}"))], with(FROM_USER, "make_new!")),
        ("one macro of a crate", user(lib("#[macro_use]\nextern crate one;", "#[macro_use(make_one)]\nextern crate one;")), FROM_USER.replace("make_far!, ", "")),
    ] {
        assert_eq!(asked.offered(&others, "app/src/user.rs", TYPED).seen, expected, "{what}");
    }
    // What is offered can be called: its type and its declaration are known.
    let others = user(lib("mod deriving;", &format!("{new}mod deriving;\nmod fresh {{\n    macro_rules! make_fresh {{ () => {{ \"f\" }}; }}\n    pub(crate) use make_fresh;\n}}")));
    for (text, expected) in [
        ("fn t() { let made¦ = make_new!(); }", "let made: char"),
        ("fn t() { let made = make_new¦!(); }", "macro_rules! make_new { () => { 'n' }; }"),
        ("use crate::fresh::make_fresh;\nfn t() { let made¦ = make_fresh!(); }", "let made: &str"),
        ("use crate::fresh::make_fresh¦;\n", "macro_rules! make_fresh { () => { \"f\" }; }"),
        ("fn t() { let made¦ = crate::fresh::make_fresh!(); }", "let made: &str"),
        ("fn t() { let made¦ = make_one!(); }", "let made: u8"),
    ] {
        assert_eq!(asked.hover(&others, "app/src/user.rs", text), expected, "{text}");
    }
    // Of two macros with one name a module sees the one above it.
    let hidden = user(format!("{LIB}macro_rules! make_top {{ () => {{ 't' }}; }}\n"));
    assert_eq!(asked.hover(&hidden, "app/src/user.rs", "fn t() { let made¦ = make_top!(); }"), "let made: u8");
}

fn macros_with_a_path(asked: &mut Asked) {
    for (path, expected) in [
        ("crate::", "make_far_out!, make_out!"),
        ("super::", "make_far_out!, make_out!"),
        ("crate::macros::", ""),
        ("crate::named::", "make_named!"),
        ("crate::again::", ""),
        ("one::", "make_far!, make_one!"),
        ("one::kept::", ""),
        ("tokens::", "make_call!"),
    ] {
        assert_eq!(asked.seen("app/src/user.rs", &format!("fn t() {{\n    {path}make¦\n}}\n")), expected, "{path}");
    }
    // What a `use` brings in has a path by it, also one of a group and one of the standard library, but not what is private to the
    // module. A struct is not taken for the macro that is made with it.
    for (path, expected) in [
        ("crate::again::other", "other_call!, other_first!, other_name!, other_out!, other_seen, other_swap"),
        ("crate::again::Other", "OtherMap, OtherTwin"),
        ("one::other", "other_take"),
    ] {
        assert_eq!(asked.seen("app/src/user.rs", &format!("fn t() {{\n    {path}¦\n}}\n")), expected, "{path}");
        assert_eq!(asked.seen("app/src/user.rs", &format!("use {path}¦;\n")), expected.replace('!', ""), "{path} in a use");
    }
    let private = lib("    pub(crate) mod inner {}\n", "    pub(crate) mod inner { fn t() { super::other¦; } }\n");
    assert_eq!(asked.seen("app/src/lib.rs", &private), "other_call!, other_first!, other_hidden, other_name!, other_out!, other_private, other_seen, other_swap");
    assert_eq!(asked.seen("app/src/user.rs", "fn t() {\n    crate::allo¦\n}\n"), "alloc");
    // What is private to a module, or to the one that has it, is seen from there, also when all of them are in one file.
    for (text, expected) in [
        (format!("{LIB}mod beside {{ fn t() {{ crate::level::deep::dee¦; }} }}\n"), "deep_shown"),
        (lib("mod level {\n", "mod level {\n    fn t() { deep::dee¦; }\n"), "deep_for_level, deep_shown"),
        (
            lib("        pub(crate) mod within {\n", "        pub(crate) mod within {\n            fn t() { crate::level::deep::dee¦; }\n"),
            "deep_for_level, deep_hidden, deep_shown, deep_used",
        ),
        (lib("mod level {\n", "mod level {\n    fn t() { deep::within::wit¦; }\n"), "within_for_level"),
    ] {
        assert_eq!(asked.seen("app/src/lib.rs", &text), expected, "{text}");
    }
}

/// The docs and the parameters of what the standard library has are read from its sources.
fn docs_of_std(asked: &mut Asked) {
    for (name, label, docs) in [("printl", "println!", "Prints to the standard output"), ("size_o", "size_of", "Returns the size of a type in bytes")] {
        let resolve = |server: &mut Server, uri: &str, line, column| {
            let items = server.completion(uri, line, column);
            let item = items.iter().find(|item| item["label"] == label).unwrap_or_else(|| panic!("no {label} in {items:?}"));
            server.send(json!({ "method": "completionItem/resolve", "params": item }))["result"]["documentation"]["value"].clone()
        };
        let found = asked.ask(&[], "app/src/user.rs", &format!("fn t() {{\n    {name}¦\n}}\n"), resolve);
        assert!(found.as_str().is_some_and(|found| found.contains(docs)), "{label}: {found}");
    }
}

fn crates_by_their_names(asked: &mut Asked) {
    let typed = |name: &str| format!("fn t() {{\n    {name}¦\n}}\n");
    let offered = |asked: &mut Asked, file: &str, text: &str| asked.seen(file, text);
    for (file, name, expected) in [
        ("app", "one", "one"),
        ("app", "st", "std, stringify!"),
        ("app", "cor", "core"),
        // Declared at the root.
        ("app", "all", "alloc"),
        ("app", "::on", "one"),
        ("old", "one", "one"),
        ("old", "toke", "tokens"),
        ("old", "all", ""),
        ("bare", "st", "stringify!"),
        ("bare", "cor", "core"),
        ("app", "proc", ""),
        ("tokens", "proc", "proc_macro"),
    ] {
        let root = if file == "tokens" { "lib" } else { "user" };
        assert_eq!(offered(asked, &format!("{file}/src/{root}.rs"), &typed(name)), expected, "{name} in {file}");
    }
    assert_eq!(offered(asked, "app/src/user.rs", "fn t(made: on¦) {}\n"), "one");
}

fn names_in_a_use(asked: &mut Asked) {
    let kept = "enum Shown { A }\nstruct Showing;\nmod shows {}\nfn show() {}\nmacro_rules! show_it { () => {}; }\n";
    let after_kept = format!("{kept}use show¦;");
    for (file, text, expected) in [
        ("app", "use on¦;", "one"),
        ("app", "pub(crate) use on¦;", "one"),
        ("app", "use {std::fmt, on¦};", "one"),
        ("app", "use ::on¦;", "one"),
        ("app", "use mak¦;", &FROM_USER.replace('!', "")),
        ("app", "use st¦;", "std"),
        ("app", "use one::mak¦;", "make_far, make_one"),
        ("app", "use one::{mak¦};", "make_far, make_one"),
        ("app", "use one::{self, ke¦};", "kept"),
        ("app", "use one::{\n    make_one,\n    kept::{\n        Ki¦\n    },\n};", "Kind"),
        ("app", "use std::{io, fm¦};", "fmt"),
        ("app", "use std::fmt as fm¦;", ""),
        ("app", &after_kept, "show_it, shows"),
        // The paths start at the root there.
        ("old", "use on¦;", "one"),
        ("old", "use dee¦;", "deep"),
        ("old", "use st¦;", "std"),
        ("old", "use toke¦;", ""),
        ("bare", "use st¦;", ""),
    ] {
        assert_eq!(asked.offered(&[], &format!("{file}/src/user.rs"), text), Offered { seen: expected.into(), by_use: String::new() }, "{text} in {file}");
    }
}

fn macros_of_attributes(asked: &mut Asked) {
    let user = "app/src/user.rs";
    assert_eq!(asked.offered(&[], user, "#[mak¦]\nfn t() {}\n"), Offered { seen: String::new(), by_use: "make_attribute tokens::make_attribute".into() });
    assert_eq!(asked.seen(user, "#[tes¦]\nfn t() {}\n"), "test");
    assert_eq!(asked.seen(user, "#[derive(Debu¦)]\nstruct T;\n"), "Debug");
    assert_eq!(asked.seen("app/src/deriving.rs", &DERIVING.replace("derive(Made)", "derive(Mad¦)")), "Made");
    // By the names that a `use` brings in.
    let used = "use tokens::{make_attribute, make_call, Made};\n";
    assert_eq!(asked.seen(user, &format!("{used}#[derive(Mad¦)]\nstruct T;\n")), "Made");
    assert_eq!(asked.seen(user, &format!("{used}#[mak¦]\nstruct T;\n")), "make_attribute");
    assert_eq!(asked.seen(user, &format!("{used}{TYPED}")), with(FROM_USER, "make_call!"));
    assert_eq!(asked.seen(user, "fn t() {\n    deriv¦\n}\n"), "");
}
