/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A name completion from elsewhere in the workspace comes with a `use` that compiles. Typing `-> HashSe` in BTCR
//! listed impl blocks (`use <AHashSet<T, S> as Clone>;`), associated functions (`use HashSetExt::new;`), paths without
//! their crate (`use hash_set::AHashSet;`) and another module's private import (`use archive_version::HashSet;`).

use super::failed_build_tests::{index_opts, write, write_native_and_app};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use serde_json::Value;

#[test]
fn variants_from_a_glob_reexport_in_an_unsaved_buffer() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_glob_variants");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    let app = r#"use native::prelude::*;
macro_rules! scene { ($e:expr) => { $e }; }
pub fn inside() -> Shade { scene!(Shade::Inherited) }
pub fn plain() -> Shade { Shade::Inherited }
"#;
    write_native_and_app(&ws, app);
    write(
        &ws,
        "native/src/lib.rs",
        r#"
mod palette { pub enum Tone { Inherited, Hidden, Visible } }
pub mod colors { pub use crate::palette::Tone as Shade; }
pub mod paint { pub use crate::colors::*; }
pub mod theme { pub use crate::paint::*; }
pub mod prelude { pub use crate::theme::*; }
pub mod unrelated { pub enum Shade { Incorrect } }
"#,
    );
    let lib = ws.join("app/src/lib.rs");
    for saved in [app.to_owned(), format!("use native::prelude::Shade;\n{app}")] {
        std::fs::write(&lib, &saved).unwrap();
        try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index");
        let mut server = Server::start(&ws);
        let uri = server.open(&lib);
        let mut version = 1;
        for (line, text) in saved.lines().enumerate().filter(|(_, s)| s.contains("Shade::Inherited")) {
            for (prefix, expected) in [("", &["Hidden", "Inherited", "Visible"][..]), ("In", &["Inherited"]), ("Hi", &["Hidden"]), ("V", &["Visible"])] {
                let edited = saved.replace(text, &text.replace("Shade::Inherited", &format!("Shade::{prefix}")));
                version += 1;
                server.notify(serde_json::json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":edited}]}}));
                let column = text.find("Inherited").unwrap() + prefix.len();
                for context in [serde_json::json!({"triggerKind":1}), serde_json::json!({"triggerKind":2,"triggerCharacter":":"})] {
                    let response = server.send(serde_json::json!({"method":"textDocument/completion","params":{
                        "textDocument":{"uri":uri},"position":{"line":line,"character":column},"context":context
                    }}));
                    let items = response["result"]["items"].as_array().unwrap();
                    let mut labels: Vec<_> = items.iter().filter(|i| i["kind"] == 20).map(|i| i["label"].as_str().unwrap()).collect();
                    labels.sort_unstable();
                    assert_eq!(labels, expected, "{text} prefix={prefix} {context}");
                }
            }
        }
    }
}

/// `(label, import)` of each item: the `use` its additional edit writes, if any.
pub(super) fn offered(items: &[Value]) -> Vec<(String, Option<String>)> {
    items
        .iter()
        .map(|i| {
            let import = i["additionalTextEdits"].as_array().and_then(|e| e.first()).and_then(|e| e["newText"].as_str()).map(|t| t.trim().to_string());
            (i["label"].as_str().unwrap_or_default().to_string(), import)
        })
        .collect()
}

#[test]
fn test_name_completion_imports_only_what_a_use_reaches() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_completion_import");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    // `Reexported` is imported inside `mod tests` only: a function outside it still needs its own `use`.
    let app = "use std::collections::HashMap;\nmod util;\npub fn uses_map(m: HashMap<u8, u8>) -> usize { util::helper(Default::default()); m.len() + native::native_api() as usize }\n#[cfg(test)]\nmod tests {\n    #[allow(unused_imports)]\n    use native::Reexported;\n}\n";
    write_native_and_app(&ws, app);
    // Another module of the crate, with a private import of `HashSet` and a private function.
    write(&ws, "app/src/util.rs", "use std::collections::HashSet;\npub fn helper(_: HashSet<u8>) {}\n#[allow(dead_code)]\nfn private_helper() {}\n");
    write(
        &ws,
        "native/src/lib.rs",
        "pub fn native_api() -> u32 { 1 }\nmod hidden {\n    pub struct Reexported;\n    pub struct NotExported;\n}\npub mod shown {\n    pub struct Shown;\n    struct Private;\n    impl Clone for Shown { fn clone(&self) -> Self { Shown } }\n}\npub use hidden::Reexported;\n",
    );
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index");
    let mut server = Server::start(&ws);
    let lib = ws.join("app/src/lib.rs");

    let mut at = |typed: &str| {
        // Typed where a value goes: a type position offers no function (`helper` below).
        let text = format!("{app}pub fn typed() {{ let _ = {typed}");
        let uri = server.open_with(&lib, &text);
        let line = text.lines().count() as u32 - 1;
        offered(&server.completion(&uri, line, text.lines().last().unwrap().len() as u32))
    };

    let hash_set = at("HashSe");
    assert!(hash_set.iter().all(|(l, _)| l.chars().all(|c| c.is_alphanumeric() || c == '_')), "names only, no impl blocks: {hash_set:?}");
    assert!(hash_set.contains(&("HashSet".into(), Some("use std::collections::HashSet;".into()))), "std's public path: {hash_set:?}");
    let first_import = hash_set.iter().find_map(|(_, u)| u.clone());
    assert_eq!(first_import.as_deref(), Some("use std::collections::HashSet;"), "std first among imports: {hash_set:?}");
    assert!(hash_set.iter().all(|(_, u)| u.as_deref().is_none_or(|u| !u.contains("util::HashSet"))), "not another module's private import: {hash_set:?}");

    let map = at("HashMa");
    assert!(map.iter().any(|(l, u)| l == "HashMap" && u.is_none()), "already imported: no second use: {map:?}");

    let re = at("Reexp");
    assert!(re.contains(&("Reexported".into(), Some("use native::Reexported;".into()))), "the crate root's re-export: {re:?}");
    assert!(at("NotExpo").iter().all(|(l, _)| l != "NotExported"), "in a private module, re-exported nowhere");
    assert!(at("Show").contains(&("Shown".into(), Some("use native::shown::Shown;".into()))));
    assert!(at("Priva").iter().all(|(l, _)| l != "Private"), "not pub");
    assert!(at("helpe").contains(&("helper".into(), Some("use crate::util::helper;".into()))), "the crate's own pub fn");
    assert!(at("private_he").iter().all(|(l, _)| l != "private_helper"), "the crate's own private fn");

    // Typed inside `mod tests`: its own `use` counts, and a new one goes there, at its indentation.
    let in_tests = app.replace("    use native::Reexported;\n}\n", "    use native::Reexported;\n    fn t() { let _ = Show }\n}\n");
    let uri = server.open_with(&lib, &in_tests);
    let line = in_tests.lines().position(|l| l.contains("fn t()")).unwrap() as u32;
    let col = in_tests.lines().nth(line as usize).unwrap().find("Show").unwrap() as u32 + 4;
    let items = server.completion(&uri, line, col);
    let shown = items.iter().find(|i| i["label"] == "Shown").expect("Shown offered");
    let edit = &shown["additionalTextEdits"][0];
    assert_eq!(edit["newText"], "    use native::shown::Shown;\n", "indented as the module's items");
    assert_eq!(edit["range"]["start"]["line"], line, "right after `mod tests`' last use");
    let re_in = server.completion(&uri, line, col - 4);
    assert!(offered(&re_in).iter().all(|(l, u)| l != "Reexported" || u.is_none()), "imported by `mod tests` itself");

    // The package's binary uses its library as another crate: `app::util::helper` is not `crate::` from `main.rs`.
    write(&ws, "app/src/lib.rs", &app.replace("mod util;", "pub mod util;").replace("pub fn uses_map", "pub(crate) fn lib_secret() {}\npub fn uses_map"));
    let main = ws.join("app/src/main.rs");
    write(&ws, "app/src/main.rs", "mod cli;\nfn main() { cli::run(); }\n");
    write(&ws, "app/src/cli.rs", "pub fn run() {}\n");
    write(&ws, "app/src/bin/tool.rs", "pub fn tool_only() {}\nfn main() { tool_only(); }\n");
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("reindex");
    let mut server = Server::start(&ws);
    let mut in_file = |file: &std::path::Path, text: &str, typed: &str| {
        let text = format!("{text}fn typed() {{ {typed}");
        let uri = server.open_with(file, &text);
        let line = text.lines().count() as u32 - 1;
        offered(&server.completion(&uri, line, text.lines().last().unwrap().len() as u32))
    };
    let items = in_file(&main, "mod cli;\nfn main() { cli::run(); }\n", "helpe");
    assert!(items.contains(&("helper".into(), Some("use app::util::helper;".into()))), "through the library: {items:?}");
    let items = in_file(&ws.join("app/src/cli.rs"), "pub fn run() {}\n", "helpe");
    assert!(items.contains(&("helper".into(), Some("use app::util::helper;".into()))), "from a module of the binary too: {items:?}");
    let items = in_file(&main, "mod cli;\nfn main() { cli::run(); }\n", "lib_sec");
    assert!(items.iter().all(|(l, u)| l != "lib_secret" || u.is_none()), "the library's pub(crate) item is no import of the binary: {items:?}");
    // An item of another binary (`src/bin/tool.rs`) is seen from neither the main binary nor the library.
    let items = in_file(&main, "mod cli;\nfn main() { cli::run(); }\n", "tool_on");
    assert!(items.iter().all(|(l, u)| l != "tool_only" || u.is_none()), "from main.rs: {items:?}");
    let items = in_file(&lib, app, "tool_on");
    assert!(items.iter().all(|(l, u)| l != "tool_only" || u.is_none()), "from the library: {items:?}");
}

/// A file names the crates it links, its tests those of `[dev-dependencies]` too. An import from any other crate of the
/// index does not compile.
#[test]
fn imports_come_from_the_crates_a_file_links() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_completion_linked");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"gadgets\", \"user\", \"bare\", \"tested\", \"renamed\"]\nresolver = \"2\"\n");
    let on_gadgets = "gadgets = { path = \"../gadgets\" }\n";
    let crates = [
        // The path of the item for others comes from a glob, and `__private` is there for the macros of the crate.
        (
            "gadgets",
            String::new(),
            "mod inner {\n    pub mod shapes {\n        pub struct Gadget;\n        pub struct Gear;\n    }\n}\npub use inner::shapes::*;\npub mod parts {\n    pub use crate::inner::shapes::*;\n}\n/// At the root it hides that of the globs.\npub struct Gear;\npub mod __private {\n    pub struct GadgetForMacros;\n}\n",
        ),
        ("user", format!("[dependencies]\n{on_gadgets}"), "pub fn make() -> gadgets::Gadget {\n    gadgets::Gadget\n}\n"),
        ("bare", String::new(), "pub fn nothing() {}\n"),
        (
            "tested",
            format!("[dev-dependencies]\n{on_gadgets}"),
            "pub fn plain() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn runs() {\n        let _ = gadgets::Gadget;\n    }\n}\n",
        ),
        ("renamed", "[dependencies]\ngadgets1 = { package = \"gadgets\", path = \"../gadgets\" }\n".to_string(), "pub fn make() -> gadgets1::Gadget {\n    gadgets1::Gadget\n}\n"),
    ];
    for (name, dependencies, text) in &crates {
        write(&ws, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{dependencies}"));
        write(&ws, &format!("{name}/src/lib.rs"), text);
    }
    // A binary without std beside a library that has it.
    let part = "pub fn go() {\n    user::make();\n}\n";
    write(&ws, "user/src/main.rs", "#![no_std]\nmod part;\nfn main() {\n    part::go();\n}\n");
    write(&ws, "user/src/part.rs", part);
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index");
    let mut server = Server::start(&ws);
    let mut typed_in = |file: &str, text: &str, name: &str| {
        let text = format!("{text}fn typed() {{ let _ = {name}");
        let uri = server.open_with(&ws.join(file), &text);
        let mut items = offered(&server.completion(&uri, text.lines().count() as u32 - 1, text.lines().last().unwrap().len() as u32));
        // Not the crates themselves.
        items.retain(|(label, _)| label.starts_with(char::is_uppercase));
        items
    };
    let hash_map = ("HashMap".to_string(), Some("use std::collections::HashMap;".to_string()));
    assert!(typed_in("user/src/lib.rs", crates[1].2, "HashMa").contains(&hash_map));
    assert_eq!(typed_in("user/src/part.rs", part, "HashMa"), []);
    let mut typed = |krate: usize, name: &str| typed_in(&format!("{}/src/lib.rs", crates[krate].0), crates[krate].2, name);
    let import = vec![("Gadget".to_string(), Some("use gadgets::Gadget;".to_string()))];
    assert_eq!(typed(1, "Gadge"), import);
    assert_eq!(typed(2, "Gadge"), []);
    assert_eq!(typed(3, "Gadge"), import);
    // By the name the package has for the crate.
    assert_eq!(typed(4, "Gadge"), [("Gadget".to_string(), Some("use gadgets1::Gadget;".to_string()))]);
    let mut gears = typed(4, "Gea");
    gears.sort();
    assert_eq!(gears, ["use gadgets1::Gear;", "use gadgets1::parts::Gear;"].map(|import| ("Gear".to_string(), Some(import.to_string()))));

    // The prelude of each edition exports `Vec`, which is one name to complete.
    let vec = typed(1, "Ve");
    assert_eq!(vec.iter().filter(|(label, import)| label == "Vec" && import.is_none()).count(), 1, "{vec:?}");
}

/// Completion right after `self.` (`self.|total += amount;`) offers the fields and methods, in an indexed file opened
/// as it is on disk (prod-code, issue #3: `items: []`).
#[test]
fn test_completion_after_self_dot_offers_fields_and_methods() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_completion_self");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    let app = "pub struct Counter {\n    total: u32,\n}\n\nimpl Counter {\n    pub fn add(&mut self, amount: u32) -> u32 {\n        self.total += amount;\n        self.total\n    }\n}\n";
    write_native_and_app(&ws, app);
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index");
    let mut server = Server::start(&ws);
    let uri = server.open(&ws.join("app/src/lib.rs"));
    let expect = |server: &mut Server, uri: &str, case: &str| {
        for (line, col) in [(6, 13), (7, 13)] {
            let labels: Vec<String> = offered(&server.completion(uri, line, col)).into_iter().map(|(l, _)| l).collect();
            assert!(labels.iter().any(|l| l == "total"), "{case}: the field at {line}:{col}: {labels:?}");
            assert!(labels.iter().any(|l| l.starts_with("add")), "{case}: the method at {line}:{col}: {labels:?}");
        }
    };
    expect(&mut server, &uri, "as indexed");
    // The struct typed in a buffer of a file indexed with other text, and in a file the index has not seen.
    write(&ws, "app/src/lib.rs", "pub fn other() {}\n");
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("reindex");
    let mut server = Server::start(&ws);
    let uri = server.open_with(&ws.join("app/src/lib.rs"), app);
    expect(&mut server, &uri, "typed over another text");
    let uri = server.open_with(&ws.join("app/src/fresh.rs"), app);
    expect(&mut server, &uri, "a file not indexed");
}

/// A name the file imports is completed as the item its `use` names, not as the first item of that name in the index:
/// `build` of `one` came first, `use zero::build;` names `zero`'s; `Made` of `one::tools` is re-exported by `one::other`.
#[test]
fn test_imported_name_is_completed_as_the_item_its_use_names() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_completion_imported_item");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"one\", \"zero\", \"two\"]\nresolver = \"2\"\n");
    let crates = [
        (
            "one",
            String::new(),
            "pub mod tools {\n    pub struct Made;\n}\npub mod other {\n    pub use crate::tools::Made;\n}\n/// What the crate `one` has.\npub fn build(only: u8) -> tools::Made {\n    let _ = only;\n    tools::Made\n}\n",
        ),
        (
            "zero",
            String::new(),
            "pub struct Made;\n/// Builds in `zero`.\npub fn build(first: u64, second: u64) -> Made {\n    let _ = (first, second);\n    Made\n}\n",
        ),
        ("two", "[dependencies]\none = { path = \"../one\" }\nzero = { path = \"../zero\" }\n".to_string(), "use zero::build;\nuse one::other::Made;\n"),
    ];
    for (name, dependencies, text) in &crates {
        write(&ws, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{dependencies}"));
        write(&ws, &format!("{name}/src/lib.rs"), text);
    }
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index");
    let mut server = Server::start(&ws);
    let two = ws.join("two/src/lib.rs");
    let two_text = crates[2].2;
    let mut typed_in = |typed: &str| {
        let text = format!("{two_text}fn typed() {{ {typed}");
        let uri = server.open_with(&two, &text);
        server.completion(&uri, text.lines().count() as u32 - 1, text.lines().last().unwrap().len() as u32)
    };

    let is_declared_in = |item: &Value, file: &str| std::path::Path::new(item["data"]["ridxDecl"]["file"].as_str().unwrap_or_default()).ends_with(file);

    let items = typed_in("let _ = bui");
    let builds: Vec<&Value> = items.iter().filter(|i| i["label"] == "build").collect();
    assert_eq!(builds.len(), 1, "one `build`, the one `use zero::build` names: {items:?}");
    assert!(is_declared_in(builds[0], "zero/src/lib.rs"), "the declaration of `zero::build`: {}", builds[0]);
    assert!(builds[0]["detail"].as_str().unwrap_or_default().contains("u64"), "the signature of `zero::build`: {}", builds[0]);
    assert!(builds[0].get("additionalTextEdits").is_none(), "imported already: no second `use`: {}", builds[0]);

    let items = typed_in("let _: Mad");
    let mades: Vec<&Value> = items.iter().filter(|i| i["label"] == "Made").collect();
    assert_eq!(mades.len(), 1, "one `Made`, the one `use one::other::Made` names: {items:?}");
    assert!(is_declared_in(mades[0], "one/src/lib.rs"), "the declaration of `one::tools::Made`: {}", mades[0]);
    assert!(mades[0].get("additionalTextEdits").is_none(), "imported already: no second `use`: {}", mades[0]);
}
