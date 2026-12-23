/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Answers that depend on where a path leads: the docs a method has from its trait and the links in them, the uses a
//! hover counts, what stands behind a module or an alias. Asked about the text of the index and about a moved one.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use ridx_format::WorkspaceIndex;
use serde_json::{json, Value};

const AREA: &str = r#"//! How large a shape is.

/// Why a shape has no area.
#[derive(Debug)]
pub struct Endless;

/// What has an area.
pub trait Area {
    /// The area, or [`Endless`] for a plane.
    fn area(&self) -> Result<u32, Endless>;
}

/// The areas of all, see [`Vec::len`].
pub fn total(all: &[&dyn Area]) -> u32 {
    all.iter().filter_map(|a| a.area().ok()).sum()
}

impl crate::round::Circle {
    /// Makes it wider.
    pub fn grow(&mut self, by: u32) {
        self.radius += by;
    }
}
"#;

const ROUND: &str = r#"use crate::area::{Area, Endless};

/// A circle.
pub struct Circle {
    pub radius: u32,
}

impl Area for Circle {
    fn area(&self) -> Result<u32, Endless> {
        Ok(3 * self.radius * self.radius)
    }
}
"#;

/// A crate with a module named like the crate it uses.
const APP: &str = r#"//! An app.

mod shapes;

use ::shapes::round::Circle as Round;
use ::shapes::Area;

/// How many.
pub fn count(all: &[&dyn Area]) -> u32 {
    ::shapes::total(all)
}

pub mod inner {
    pub fn sum() -> u32 {
        super::shapes::sides() + ::shapes::total(&[])
    }
}

pub fn largest(mut round: Round) -> u32 {
    let sides = shapes::sides();
    round.grow(sides);
    let count = count(&[&round]);
    round.area().unwrap_or(count + sides)
}
"#;

/// Text at the end of the file that was not saved.
const TYPED: &str = r#"
fn typed(first: u32, second: u32) -> u32 {
    use ::shapes::round as circles;
    circles::other;
    typed(1, 2)
}
"#;

#[test]
fn an_answer_is_about_the_item_its_path_leads_to() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_path_answers");
    let root = dir.0.canonicalize().unwrap().join("ws");
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"shapes\", \"app\"]\nresolver = \"2\"\n");
    for (name, dependency) in [("shapes", ""), ("app", "shapes = { path = \"../shapes\" }\n")] {
        write(&root, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependency}"));
    }
    write(&root, "shapes/src/lib.rs", "pub mod area;\npub mod round;\n\npub use area::*;\n");
    write(&root, "shapes/src/area.rs", AREA);
    write(&root, "shapes/src/round.rs", ROUND);
    write(&root, "app/src/lib.rs", APP);
    write(&root, "app/src/shapes.rs", "/// How many sides.\npub fn sides() -> u32 {\n    4\n}\n");
    let index = try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index").variant_out_dir;

    let mut server = Server::start(&root);
    // Asks about the place of `|` in `mark`, with `moved` new lines on top of the file and `typed` at its end.
    let mut ask = |method: &str, moved: usize, typed: &str, mark: &str| {
        let text = format!("{}{APP}{typed}", "// moved\n".repeat(moved));
        let uri = server.open_with(&root.join("app/src/lib.rs"), &text);
        let at = text.find(&mark.replace('|', "")).unwrap_or_else(|| panic!("no `{mark}`")) + mark.find('|').unwrap();
        let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
        let position = json!({ "line": text[..at].matches('\n').count(), "character": at - line_start });
        server.send(json!({ "method": format!("textDocument/{method}"), "params": { "textDocument": { "uri": uri }, "position": position } }))["result"].clone()
    };
    for moved in [0, 3] {
        let mut hover = |mark: &str| ask("hover", moved, "", mark)["contents"]["value"].as_str().unwrap_or_default().to_string();
        // The docs are those of the trait's method, and their links are read in the module of the trait.
        let area = hover("round.|area()");
        assert!(area.contains("The area, or [`Endless`](https://docs.rs/shapes/0.1.0/shapes/area/struct.Endless.html) for a plane."), "{area}");
        // A use counts wherever the `impl` stands, and a local is none of the function it is named like.
        for (mark, uses) in [("round.|grow(", 1), ("pub fn |count(", 1), ("= shapes::|sides()", 2), ("::shapes::|total(all)", 2)] {
            let counted = hover(mark);
            assert!(counted.contains(&format!("**Blast Radius:** {uses} direct reference")), "{moved} lines more, {mark}: {counted}");
        }
        let circle = ask("typeDefinition", moved, "", "&[&|round]");
        assert!(circle["uri"].as_str().is_some_and(|uri| uri.ends_with("/shapes/src/round.rs")) && circle["range"]["start"]["line"] == 3, "{circle}");
    }

    let mut labels = |mark: &str| -> Vec<String> {
        let list = ask("completion", 1, TYPED, mark);
        list["items"].as_array().or(list.as_array()).into_iter().flatten().filter_map(|i| i["label"].as_str().map(str::to_string)).collect()
    };
    assert_eq!(labels("super::shapes::|sides"), ["sides"], "the module of the app, from an inline module");
    assert_eq!(labels("circles::|other"), ["Circle"], "a module of the crate under another name");
    let help = ask("signatureHelp", 1, TYPED, "typed(1, |2)");
    assert_eq!((&help["signatures"][0]["label"], &help["activeParameter"]), (&json!("fn typed(first: u32, second: u32) -> u32"), &json!(1)));

    paths_from_a_file(&WorkspaceIndex::open(&index).unwrap(), root.join("app/src/lib.rs").to_str().unwrap());
}

/// What the paths written in `file`, the root of `app`, lead to: the crate and the path its shard has for the item.
fn paths_from_a_file(ws: &WorkspaceIndex, file: &str) {
    for (written, krate, path) in [
        ("::shapes", "shapes", "shapes"),
        ("::shapes::round", "shapes", "round"),
        ("::shapes::round::Circle", "shapes", "round::Circle"),
        // Through `pub use area::*`.
        ("::shapes::Area", "shapes", "area::Area"),
        ("shapes", "app", "app::shapes"),
        ("self::shapes", "app", "app::shapes"),
        ("crate::shapes", "app", "app::shapes"),
        ("crate::inner", "app", "inner"),
        ("Round", "shapes", "round::Circle"),
    ] {
        let found = ws.resolve_qualifier(file, written).unwrap_or_else(|| panic!("`{written}` leads nowhere"));
        assert_eq!((ws.readers()[found.reader_idx.unwrap()].crate_name(), found.path), (krate, path), "{written}");
    }
    for nothing in ["::shapes::Round", "::shapes::sides", "::app::none"] {
        assert_eq!(ws.resolve_qualifier(file, nothing).map(|d| d.path), None, "{nothing}");
    }
}

#[test]
fn the_uses_of_another_crates_function_are_not_mixed_in() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_same_path_in_two_crates");
    let root = dir.0.canonicalize().unwrap().join("ws");
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"beside\"]\nresolver = \"2\"\n");
    // Both crates have a function at `util::idle`; only that of `beside` has a use.
    for (name, util) in [("app", "pub fn idle() -> u32 {\n    1\n}\n"), ("beside", "pub fn idle() -> u32 {\n    2\n}\n\npub fn busy() -> u32 {\n    crate::called()\n}\n")] {
        write(&root, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"));
        write(&root, &format!("{name}/src/util.rs"), util);
    }
    write(&root, "app/src/lib.rs", "pub mod util;\n");
    write(&root, "beside/src/lib.rs", "pub mod util;\n\npub fn called() -> u32 {\n    util::idle()\n}\n");
    try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");

    let mut server = Server::start(&root);
    let mut wraps = |file: &str| -> usize {
        let uri = server.open(&root.join(file));
        server.code_actions(&uri, 0, 8).iter().filter(|a| a["title"].as_str().is_some_and(|t| t.starts_with("Wrap return type"))).count()
    };
    assert_eq!((wraps("app/src/util.rs"), wraps("beside/src/util.rs")), (2, 0));
    let mut deleted = |file: &str| -> Value {
        let uri = server.open(&root.join(file));
        server.send(json!({ "method": "ridx/safeDelete", "params": { "textDocument": { "uri": uri }, "position": { "line": 0, "character": 8 } } }))["result"].clone()
    };
    let (unused, used) = (deleted("app/src/util.rs"), deleted("beside/src/util.rs"));
    assert!(unused["edit"].is_object(), "{unused}");
    assert_eq!((&used["reason"], used["remainingUses"].as_array().map(Vec::len)), (&json!("used"), Some(1)), "{used}");
}
