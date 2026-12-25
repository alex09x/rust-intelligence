/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a crate has at its root: items its `use`s bring in, by a glob too, and the names other crates have it by.

use super::completion_import_tests::offered;
use super::failed_build_tests::{index_opts, write};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use serde_json::Value;

const BASE: &str = r#"mod api {
    pub struct Foo;
    pub struct Both {
        pub size: u32,
    }
}
pub use api::*;
#[allow(non_snake_case)]
pub fn Both() {}
mod hidden {
    pub struct Secret;
    pub fn secret_of(_: Secret) {}
}
use hidden::*;
pub mod deep {
    pub struct Item;
}
pub use deep::Item as Renamed;
pub fn uses() {
    secret_of(Secret);
}
"#;

const APP: &str = r#"use core_base::Foo;
pub fn run(_: Foo) {
    core_base::uses();
    let _: core_base::Renamed = core_base::deep::Item;
}
"#;

const PLAIN: &str = "pub fn plain() {\n    base::uses();\n}\n";

#[test]
fn the_names_at_the_root_of_a_crate() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_root_names");
    let ws = dir.0.canonicalize().unwrap().join("ws");
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"base\", \"plain\"]\nresolver = \"2\"\n");
    for (name, dependency, text) in
        [("base", "", BASE), ("app", "core_base = { package = \"base\", path = \"../base\" }\n", APP), ("plain", "base = { path = \"../base\" }\n", PLAIN)]
    {
        write(&ws, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependency}"));
        write(&ws, &format!("{name}/src/lib.rs"), text);
    }
    try_run_indexing(index_opts(&ws, &dir.0.join("cas"), &driver)).expect("index");
    let mut server = Server::start(&ws);
    let file = |name: &str| ws.join(name).join("src/lib.rs");
    let mut names = |name: &str, typed: &str, mark: &str| {
        let text = format!(
            "{}{typed}",
            match name {
                "base" => BASE,
                "app" => APP,
                _ => PLAIN,
            }
        );
        let mut offered = offered(server.ask("completion", &file(name), &text, mark)["items"].as_array().unwrap());
        offered.sort();
        offered.into_iter().map(|(label, import)| import.unwrap_or(label)).collect::<Vec<_>>()
    };
    // What a public glob brings in; an item of the root hides only one that would have its name (`Both` is a type of
    // `api` and a function of the root).
    assert_eq!(names("app", "fn a() {\n    core_base::Fo\n}\n", "core_base::Fo|\n"), ["Foo"]);
    assert_eq!(names("app", "fn a() {\n    core_base::\n}\n", "core_base::|\n"), ["Both", "Both", "Foo", "Renamed", "deep", "uses"]);
    assert_eq!(names("plain", "fn a(_: Bot", "a(_: Bot|"), ["use base::Both;"]);
    // What a private glob brings in is there for the crate alone.
    assert_eq!(names("base", "fn a() {\n    crate::Sec\n}\n", "crate::Sec|\n"), ["Secret"]);
    assert!(names("app", "fn a() {\n    core_base::Sec\n}\n", "core_base::Sec|\n").is_empty());
    // A module typed since the last index has the name now, and nothing of the crate `base` is behind it.
    assert_eq!(names("app", "mod core_base {\n    pub fn local() {}\n}\nfn a() {\n    core_base::\n}\n", "core_base::|\n}\n"), ["local"]);

    // The crate is found under each of its names, from each of them.
    let places = |answer: &Value| {
        let of = |found: &Value| {
            let file = found["uri"].as_str().unwrap().rsplit_once("/src/").unwrap().0.rsplit('/').next().unwrap().to_string();
            (file, found["range"]["start"]["line"].as_u64().unwrap(), found["range"]["start"]["character"].as_u64().unwrap())
        };
        let mut places: Vec<_> = answer.as_array().map_or_else(|| vec![of(answer)], |all| all.iter().map(of).collect());
        places.sort();
        places
    };
    let everywhere = [("app", 0, 4), ("app", 2, 4), ("app", 3, 11), ("app", 3, 32), ("base", 0, 0), ("plain", 1, 4)].map(|(file, line, col)| (file.to_string(), line, col));
    assert_eq!(places(&server.ask("references", &file("app"), APP, "    |core_base::uses")), everywhere);
    assert_eq!(places(&server.ask("references", &file("plain"), PLAIN, "    |base::uses")), everywhere);
    assert!(server.ask("prepareRename", &file("app"), APP, "    |core_base::uses").is_null());

    // An export under another name, saved and typed.
    let renamed = [("base".to_string(), 15, 15)];
    assert_eq!(places(&server.ask("definition", &file("app"), APP, "core_base::|Renamed")), renamed);
    let typed = format!("// Moved.\n{APP}fn a(_: core_base::Renamed) {{}}\n");
    assert_eq!(places(&server.ask("definition", &file("app"), &typed, "a(_: core_base::|Renamed")), renamed);
}
