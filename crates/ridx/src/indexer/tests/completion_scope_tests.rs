/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in scope where one is typed: each is offered once, as the item that the module, a block or a `use` there has by
//! that name, and without a second `use`.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::protocol::path_to_uri;
use serde_json::Value;
use std::path::Path;

/// A crate whose items other crates call the same.
const FIRST: &str = "pub fn make(first: u8) {}\npub struct MakeBox;\npub mod parts {\n    pub fn make_part(of_first: u8) {}\n}\n";

const MAKER: &str = r#"/// Makes it.
pub fn make(size: u8, deep: bool) {}
pub struct MakeBox;
pub mod parts {
    pub use crate::make as make_again;
    pub fn make_part(size: u8) {}
    pub mod make_part {}
    pub enum MakeKind {
        MakeOne,
        MakeTwo(u8),
    }
    pub fn r#type(make: u8) {}
}
"#;

const LIB: &str = r#"pub mod own;
pub fn make_here() {}
pub mod nested {
    pub fn make_nested() {}
    pub mod low {
        pub fn make_low() {}
    }
}
pub enum MakeE {
    MakeA,
    MakeB,
}
"#;

const OWN: &str = "pub fn make_own() {}\npub fn make() {}\nuse self::make as make_near;\n";

/// What is offered for the name typed before `¦` and needs no `use`, each with the file and the line it is declared at.
fn in_scope(server: &mut Server, file: &Path, text: &str) -> Vec<String> {
    let at = text.find('¦').unwrap();
    let typed = &text[text[..at].rfind(|c: char| !c.is_alphanumeric() && c != '_').map_or(0, |i| i + 1)..at];
    let (line, column) = (text[..at].matches('\n').count(), at - text[..at].rfind('\n').map_or(0, |i| i + 1));
    let uri = server.open_with(file, &text.replace('¦', ""));
    let items = server.completion(&uri, line as u32, column as u32);
    let is_name = |item: &&Value| !matches!(item["kind"].as_u64(), Some(14 | 15)) && item["label"].as_str().is_some_and(|label| label.starts_with(typed));
    let declared = |item: &Value| {
        let (file, line) = (item["data"]["ridxDecl"]["file"].as_str().unwrap_or("?").replace('\\', "/"), &item["data"]["ridxDecl"]["line"]);
        format!("{} {}:{line}", item["label"].as_str().unwrap(), file.rsplit("/ws/").next().unwrap().replace("/src/", "/").replace("/lib.rs", ""))
    };
    let is_crate = |item: &&Value| item["label"] == "maker";
    let mut names: Vec<String> = items.iter().filter(is_name).filter(|item| item.get("additionalTextEdits").is_none() && !is_crate(item)).map(declared).collect();
    names.sort();
    names
}

#[test]
fn names_are_offered_as_the_module_or_block_has_them() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_names_in_scope");
    let root = dir.0.canonicalize().unwrap().join("ws");
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"a_first\", \"maker\", \"app\"]\nresolver = \"2\"\n");
    for (name, dependencies, text) in [("a_first", "", FIRST), ("maker", "", MAKER), ("app", "a_first = { path = \"../a_first\" }\nmaker = { path = \"../maker\" }\n", LIB)] {
        write(&root, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependencies}"));
        write(&root, &format!("{name}/src/lib.rs"), text);
    }
    write(&root, "app/src/own.rs", OWN);
    try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");

    let (server, file) = (&mut Server::start(&root), &root.join("app/src/lib.rs"));
    let typed = "fn typed() {\n    let _ = make¦;\n}\n";
    // One line more in front of the items of the file.
    for (import, expected) in [
        ("use maker::make;", &["make maker:2", "make_here app:3"] as &[&str]),
        ("use a_first::make;", &["make a_first:1", "make_here app:3"]),
        ("use maker::make as made;", &["make_here app:3"]),
        ("use a_first::make as make_other;", &["make_here app:3", "make_other a_first:1"]),
        ("use maker::parts::make_again;", &["make_again maker:2", "make_here app:3"]),
        ("use own::make;", &["make app/own.rs:2", "make_here app:3"]),
        ("use self::nested::make_nested;", &["make_here app:3", "make_nested app:5"]),
        ("use crate::nested::low::make_low;", &["make_here app:3", "make_low app:7"]),
        // A function and a module.
        ("use maker::parts::make_part;", &["make_here app:3", "make_part maker:6", "make_part maker:7"]),
        ("use maker::parts::*;", &["make_again maker:2", "make_here app:3", "make_part maker:6", "make_part maker:7"]),
    ] {
        assert_eq!(in_scope(server, file, &format!("{import}\n{LIB}{typed}")), expected, "{import}");
    }
    for (what, text, expected) in [
        ("a raw name", format!("use maker::parts::r#type;\n{LIB}{}", typed.replace("make", "typ")), &["type maker:12", "typed app:14"] as &[&str]),
        ("a struct", format!("use maker::MakeBox;\n{LIB}{}", typed.replace("make", "MakeB")), &["MakeBox maker:3"]),
        ("variants", format!("use MakeE::*;\n{LIB}{}", typed.replace("make", "Make")), &["MakeA app:11", "MakeB app:12", "MakeE app:10"]),
        ("in a function", format!("{LIB}fn typed() {{\n    use a_first::make;\n    let _ = make¦;\n}}\n"), &["make a_first:1", "make_here app:2"]),
        ("in a block, by a glob", format!("{LIB}fn typed() {{\n    {{\n        use MakeE::*;\n        let _ = MakeA¦;\n    }}\n}}\n"), &["MakeA app:10"]),
        (
            "an import of what the block around has",
            format!("{LIB}fn typed() {{\n    fn made(outer: u8) {{}}\n    use made as make_late;\n    {{\n        fn made(inner: u8) {{}}\n        let _ = make_l¦;\n    }}\n}}\n"),
            &["make_late app:14"],
        ),
        (
            "a type beside a function of its name",
            format!("use maker::MakeBox;\n{LIB}fn typed() {{\n    fn MakeBox() {{}}\n    {{\n        use MakeBox as MakeLate;\n        let _: MakeL¦ = 1;\n    }}\n}}\n"),
            &["MakeLate maker:3"],
        ),
        ("outside of the block", format!("{LIB}fn typed() {{\n    {{\n        use a_first::make;\n    }}\n    let _ = make¦;\n}}\n"), &["make_here app:2"]),
        (
            "a module of tests",
            format!("use maker::make;\n{LIB}mod tests {{\n    use super::*;\n    {typed}    fn make_later() {{}}\n}}\n"),
            &["make maker:2", "make_here app:3", "make_later app:19"],
        ),
        ("a module by itself", format!("use maker::make;\n{LIB}mod plain {{\n    fn make_help() {{}}\n    {typed}}}\n"), &["make_help app:15"]),
        (
            "a module in a module",
            LIB.replace("pub fn make_low() {}", &format!("pub fn make_low() {{}}\n        use super::super::own::make;\n        {typed}")),
            &["make app/own.rs:2", "make_low app:6"],
        ),
        ("two globs", format!("use maker::*;\nuse a_first::*;\n{LIB}{typed}"), &["make_here app:4"]),
        (
            "after an edit in the block",
            format!("{LIB}fn typed() {{\n    let _ = 1;\n    use maker::make;\n    fn make_inner() {{}}\n    let _ = make¦;\n}}\n"),
            &["make maker:2", "make_here app:2", "make_inner app:16"],
        ),
        (
            "a function and the module it comes from",
            format!("{LIB}mod make_it {{\n    pub fn make_it() {{}}\n}}\nuse self::make_it::make_it;\n{}", typed.replace("make", "make_i")),
            &["make_it app:13", "make_it app:14"],
        ),
        // A function leaves the name free for a type: another crate's struct comes with its `use`.
        ("a type", format!("use maker::make as MakeBox;\n{LIB}fn typed(_: MakeB¦) {{}}\n"), &[]),
        ("a variable of the name", format!("use maker::make;\n{LIB}fn typed(make: u8) {{\n    let _ = make¦;\n}}\n"), &["make ?:null", "make_here app:3"]),
    ] {
        assert_eq!(in_scope(server, file, &text), expected, "{what} in\n{text}");
    }
    // In a new file that no `mod` declares yet the `use`s are looked up by their paths.
    for (import, expected) in [("use maker::make;", "make maker:2"), ("use a_first::make;", "make a_first:1"), ("use crate::own::make;", "make app/own.rs:2")] {
        assert_eq!(in_scope(server, &root.join("app/src/new.rs"), &format!("{import}\n{typed}")), [expected], "{import}");
    }
    // A file that is not open is asked about by its text on disk: behind `use s` the words of a path, and no item's.
    let items = server.completion(&path_to_uri(&root.join("app/src/own.rs").to_string_lossy()), 2, 5);
    let words: Vec<&str> = items.iter().filter(|item| item["kind"] == 14).filter_map(|item| item["label"].as_str()).collect();
    assert_eq!(words, ["self::", "super::"]);
}
