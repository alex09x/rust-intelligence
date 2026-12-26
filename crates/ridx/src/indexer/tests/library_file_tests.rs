/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Questions about the sources of a library, that of a dependency and the standard library (issue #177). The index has the items of these, and
//! nothing of where their own code uses them.

use super::lsp_server::place;
use super::open_project::Project;
use super::*;
use crate::lsp::navigation::type_definition_parse::sysroot_rust_src;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use serde_json::{json, Value};
use std::path::Path;

const LIB: &str = "mod round;\n#[cfg(feature = \"extra\")]\nmod extra;\npub use round::Round;\n\npub struct Square {\n    side: u32,\n}\n\nimpl Square {\n    pub fn new(side: u32) -> Self {\n        Square { side }\n    }\n\n    pub fn area(&self) -> u32 {\n        self.side * self.side + round::corner(self.half())\n    }\n\n    fn half(&self) -> u32 {\n        self.side / 2\n    }\n}\n";
const ROUND: &str = "use crate::Square;\n\npub struct Round(pub u32);\n\n/// What is cut off.\npub(crate) fn corner(half: u32) -> u32 {\n    half + Round(half).0\n}\n\npub fn of(square: &Square) -> Option<u32> {\n    Some(corner(square.area()))\n}\n\nuse crate::Square as Shape;\npub fn is_there(shape: Option<&Shape>) -> bool {\n    shape.is_some()\n}\n\nimpl Round {\n    pub fn small() -> Self {\n        Self(1)\n    }\n}\n";
/// Not compiled: the feature is off.
const EXTRA: &str = "use crate::round::corner;\nuse crate::Square;\n\npub fn more(square: &Square) -> u32 {\n    corner(square.area())\n}\n";

const APP: &str = "pub fn area() -> u32 {
    shapes::Square::new(2).area()
}
#[cfg(elsewhere)]
pub fn far(square: &shapes::Square) -> u32 {
    square.area()
}
pub fn known(size: Option<u32>) -> bool {
    size.is_some_and(|size| size > 1) || area().checked_add(1).is_some_and(|size| size > 2)
}
#[cfg(elsewhere)]
pub fn known_there(size: Option<u32>) -> bool {
    size.is_some_and(|size| size > 3)
}
pub fn written(size: u32) -> String {
    size.to_string()
}
";

/// The folder of the library, one of those where Cargo keeps what it has loaded.
const SHAPES: &str = "../../.cargo/registry/src/index/shapes";

/// The package `app`, which uses `shapes`.
fn project() -> Option<Project> {
    let app = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nshapes = { path = \"../.cargo/registry/src/index/shapes\" }\n\n[workspace]\n";
    let shapes = "[package]\nname = \"shapes\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n";
    let [manifest, lib, round, extra] = ["Cargo.toml", "src/lib.rs", "src/round.rs", "src/extra.rs"].map(|file| format!("{SHAPES}/{file}"));
    Project::new(&[(&manifest, shapes), (&lib, LIB), (&round, ROUND), (&extra, EXTRA), ("../Cargo.toml", app), ("lib.rs", APP)])
}

/// What `textDocument/{method}` says of the name at `|` in `mark`, a part of the text of `file`.
fn asked(project: &mut Project, method: &str, file: &Path, mark: &str) -> Value {
    let (line, character) = place(&std::fs::read_to_string(file).unwrap().replace("\r\n", "\n"), mark);
    let params = json!({ "textDocument": { "uri": path_to_uri(file.to_str().unwrap()) }, "position": { "line": line, "character": character }, "newName": "renamed" });
    let answer = project.server.send(json!({ "method": format!("textDocument/{method}"), "params": params }));
    if answer["error"].is_object() {
        answer["error"]["message"].clone()
    } else {
        answer["result"].clone()
    }
}

/// The file and the line that the definition is on.
fn definition(project: &mut Project, file: &Path, mark: &str) -> String {
    let found = asked(project, "definition", file, mark);
    let found = found.as_array().and_then(|all| all.first()).cloned().unwrap_or(found);
    let Some(path) = found["uri"].as_str().map(uri_to_path) else { return format!("{mark}: none") };
    let line = std::fs::read_to_string(&path).unwrap().lines().nth(found["range"]["start"]["line"].as_u64().unwrap() as usize).unwrap().trim().to_string();
    format!("{}: {line}", Path::new(&path).file_name().unwrap().to_str().unwrap())
}

/// The code that hover shows, and the lines that are highlighted, from 1.
fn hover_and_highlights(project: &mut Project, file: &Path, mark: &str) -> (Vec<String>, Vec<u64>) {
    let hover = asked(project, "hover", file, mark);
    let code = hover["contents"]["value"].as_str().unwrap_or_default().split("\n---\n").next().unwrap();
    let code = code.lines().filter(|line| !line.is_empty() && !line.starts_with("```")).map(|line| line.trim().to_string()).collect();
    let highlights = asked(project, "documentHighlight", file, mark);
    let mut lines: Vec<u64> = highlights.as_array().into_iter().flatten().map(|found| found["range"]["start"]["line"].as_u64().unwrap() + 1).collect();
    lines.sort();
    (code, lines)
}

#[test]
fn names_in_the_sources_of_a_dependency_are_known() {
    let _lock = lock_indexer_test();
    let Some(mut project) = project() else { return };
    let src = project.src.join(SHAPES).join("src").canonicalize().unwrap();
    let src = Path::new(src.to_str().unwrap().trim_start_matches(r"\\?\")).to_path_buf();
    let [lib, round, extra] = ["lib.rs", "round.rs", "extra.rs"].map(|file| src.join(file));
    let (side, corner) = ("lib.rs: side: u32,", "round.rs: pub(crate) fn corner(half: u32) -> u32 {");
    for state in ["closed", "open"] {
        if state == "open" {
            [&lib, &round, &extra].into_iter().for_each(|file| drop(project.server.open(file)));
        }
        for (file, mark, found) in [
            (&lib, "self.|side * self", side),
            (&lib, "Square { |side }", side),
            (&lib, "round::|corner(self", corner),
            (&lib, "self.|half()", "lib.rs: fn half(&self) -> u32 {"),
            (&round, "Some(|corner(", corner),
            (&round, "(square.|area()", "lib.rs: pub fn area(&self) -> u32 {"),
            (&round, "-> |Option<u32>", "option.rs: pub enum Option<T> {"),
            (&extra, "    |corner(square", corner),
            (&extra, "square.|area()", "lib.rs: pub fn area(&self) -> u32 {"),
            // Where a name is declared it stands for that.
            (&lib, "    |side: u32,", side),
            (&lib, "fn |half", "lib.rs: fn half(&self) -> u32 {"),
            (&round, "struct |Round", "round.rs: pub struct Round(pub u32);"),
            (&extra, "fn |more", "extra.rs: pub fn more(square: &Square) -> u32 {"),
        ] {
            assert_eq!(definition(&mut project, file, mark), found, "{state} {mark}");
        }
        let (hover, lines) = hover_and_highlights(&mut project, &lib, "self.|side * self");
        assert_eq!((hover, lines), (vec!["shapes::Square".to_string(), "side: u32".to_string()], vec![7, 12, 16, 16, 20]), "{state}");
        let (hover, lines) = hover_and_highlights(&mut project, &round, "Some(|corner(");
        assert_eq!((hover, lines), (vec!["shapes::round".to_string(), "pub(crate) fn corner(half: u32) -> u32".to_string()], vec![6, 11]), "{state}");
        // By the name that a `use … as` gives and by `Self`, too.
        let (shape, circle) = (&[1, 10, 14, 15][..], &[3, 7, 19, 20, 21][..]);
        for (mark, expected) in [("square: &|Square", shape), ("Option<&|Shape>", shape), ("crate::|Square;", shape), ("struct |Round", circle), ("half + |Round(half)", circle)] {
            assert_eq!(hover_and_highlights(&mut project, &round, mark).1, expected, "{state} {mark}");
            let found = asked(&mut project, "references", &round, mark);
            let mut lines: Vec<u64> = found
                .as_array()
                .into_iter()
                .flatten()
                .filter(|one| one["uri"].as_str().unwrap().ends_with("/round.rs"))
                .map(|one| one["range"]["start"]["line"].as_u64().unwrap() + 1)
                .collect();
            lines.sort();
            assert_eq!(lines, expected, "{state} {mark}: {found}");
        }
        let (hover, lines) = hover_and_highlights(&mut project, &extra, "square.|area()");
        assert!(hover.iter().any(|line| line == "pub fn area(&self) -> u32") && lines == [5], "{state} {hover:?} {lines:?}");

        // Not the user's to edit.
        for (file, mark, name) in [(&lib, "fn |half", "half"), (&round, "corner(|half: u32", "half"), (&round, "Some(|corner(", "corner"), (&extra, "fn |more", "more")] {
            for request in ["prepareRename", "rename"] {
                assert_eq!(asked(&mut project, request, file, mark), format!("Cannot rename external symbol '{name}'"), "{state}");
            }
        }
    }
}

#[test]
fn references_that_are_asked_for_in_a_dependency_have_the_code_for_another_platform() {
    let _lock = lock_indexer_test();
    let Some(mut project) = project() else { return };
    let lib = project.src.join(SHAPES).join("src/lib.rs").canonicalize().unwrap();
    let lib = Path::new(lib.to_str().unwrap().trim_start_matches(r"\\?\")).to_path_buf();
    let found = asked(&mut project, "references", &lib, "pub fn |area");
    let of_app = found.as_array().into_iter().flatten().filter(|one| !one["uri"].as_str().unwrap().contains("/registry/"));
    let mut lines: Vec<u64> = of_app.map(|one| one["range"]["start"]["line"].as_u64().unwrap() + 1).collect();
    lines.sort();
    assert_eq!(lines, [2, 6], "{found}");
}

/// A look into the source of a library leaves what the code of the workspace has of it: types, methods and the uses in code for another platform.
#[test]
fn a_question_in_a_library_hides_nothing_of_it_from_the_workspace() {
    let _lock = lock_indexer_test();
    let Some(mut project) = project() else { return };
    let app = project.src.join("lib.rs");
    let unsaved = std::fs::read_to_string(&app).unwrap() + "pub fn fresh(square: &shapes::Square, size: Option<u32>) -> bool {\n    let made = square.area();\n    let known = size.is_some_and(|size| size > made);\n    square.\n}\n";
    let uri = project.server.open_with(&app, &unsaved);
    let lib = project.src.join(SHAPES).join("src/lib.rs").canonicalize().unwrap();
    let lib = Path::new(lib.to_str().unwrap().trim_start_matches(r"\\?\")).to_path_buf();
    let option = sysroot_rust_src().map(|src| src.join("library/core/src/option.rs")).filter(|file| file.is_file());
    let told = |project: &mut Project| {
        let mut shown = ["let |made", "let |known", "square.|area();"]
            .map(|mark| {
                let (line, character) = place(&unsaved, mark);
                let params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
                let hover = project.server.send(json!({ "method": "textDocument/hover", "params": params }))["result"]["contents"]["value"].as_str().unwrap_or("none").to_string();
                ["let made: u32", "let known: bool", "pub fn area(&self) -> u32"].into_iter().find(|expected| hover.contains(expected)).unwrap_or("none").to_string()
            })
            .to_vec();
        let (line, character) = place(&unsaved, "    square.|\n");
        let items = project.server.completion(&uri, line, character);
        shown.extend(items.iter().filter_map(|item| item["label"].as_str()).filter(|label| label.starts_with("area")).map(str::to_string));
        let uses = asked(project, "references", &lib, "pub fn |area");
        let count = uses.as_array().into_iter().flatten().filter(|one| one["uri"].as_str().unwrap().ends_with("/app/src/lib.rs")).count();
        shown.push(format!("{count} uses"));
        shown
    };
    let expected = ["let made: u32", "let known: bool", "pub fn area(&self) -> u32", "area", "3 uses"];
    assert_eq!(told(&mut project), expected);
    for state in ["closed", "open"] {
        for (file, mark) in [Some((&lib, "fn |half")), option.as_ref().map(|option| (option, "const fn |is_some_and"))].into_iter().flatten() {
            if state == "open" {
                project.server.open(file);
            }
            assert!(!hover_and_highlights(&mut project, file, mark).0.is_empty(), "{state} {mark}");
            assert_eq!(told(&mut project), expected, "{state} {mark}");
        }
    }
}

/// Asked where the standard library declares them. Its index does not have the methods that it implements a trait with, as `to_string`.
#[test]
fn the_uses_and_the_callers_of_what_the_standard_library_has() {
    let _lock = lock_indexer_test();
    let (Some(mut project), Some(library)) = (project(), sysroot_rust_src()) else { return };
    let [option, string] = ["core/src/option.rs", "alloc/src/string.rs"].map(|file| library.join("library").join(file));
    let own = |found: &Value, uri: fn(&Value) -> &Value| {
        let found = found.as_array().cloned().unwrap_or_default();
        found.into_iter().filter(|one| uri(one).as_str().unwrap().ends_with("/app/src/lib.rs")).collect::<Vec<_>>()
    };
    for state in ["closed", "open"] {
        if state == "open" {
            [&option, &string].into_iter().for_each(|file| drop(project.server.open(file)));
        }
        for (file, mark, uses, callers) in [
            (&option, "const fn |is_some_and", &[9, 9, 13][..], &["known", "known_there"][..]),
            (&option, "enum |Option", &[8, 12], &[]),
            (&option, "struct |Item", &[], &[]),
            (&string, "fn |to_string(&self) -> String {", &[16], &["written"]),
            (&string, "fn |to_string(&self) -> String;", &[16], &["written"]),
        ] {
            let found = asked(&mut project, "references", file, mark);
            let mut lines: Vec<u64> = own(&found, |one| &one["uri"]).iter().map(|one| one["range"]["start"]["line"].as_u64().unwrap() + 1).collect();
            lines.sort();
            assert_eq!(lines, uses, "{state} {mark}: {found}");
            let item = asked(&mut project, "prepareCallHierarchy", file, mark)[0].clone();
            let calls = project.server.send(json!({ "method": "callHierarchy/incomingCalls", "params": { "item": item } }))["result"].clone();
            let mut found: Vec<String> = own(&calls, |call| &call["from"]["uri"]).iter().map(|call| call["from"]["name"].as_str().unwrap().to_string()).collect();
            found.sort();
            assert_eq!(found, callers, "{state} {mark}: {calls}");
        }
    }
}

/// The names in the lines that a rename changes: the file and the line of each, from 1.
fn renamed(project: &mut Project, file: &Path, mark: &str) -> Vec<String> {
    let edit = asked(project, "rename", file, mark);
    let documents =
        edit["documentChanges"].as_array().cloned().unwrap_or_default().into_iter().map(|document| (document["textDocument"]["uri"].clone(), document["edits"].clone()));
    let changes = edit["changes"].as_object().cloned().unwrap_or_default().into_iter().map(|(uri, edits)| (json!(uri), edits));
    let mut places = Vec::new();
    for (uri, edits) in documents.chain(changes) {
        let path = uri_to_path(uri.as_str().unwrap());
        let name = path.replace('\\', "/").rsplit('/').take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/");
        places.extend(edits.as_array().unwrap().iter().map(|edit| format!("{name}:{}", edit["range"]["start"]["line"].as_u64().unwrap() + 1)));
    }
    places.sort();
    places
}

/// A package outside of the folder of the workspace is one of the user's own, when no cache has it.
#[test]
fn a_package_beside_the_workspace_is_edited_like_those_in_it() {
    let _lock = lock_indexer_test();
    let package = |name: &str, more: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{more}");
    let Some(mut project) = Project::new(&[
        ("../../shapes/Cargo.toml", &package("shapes", "")),
        ("../../shapes/src/lib.rs", &LIB.replace("#[cfg(feature = \"extra\")]\nmod extra;\n", "\n\n")),
        ("../../shapes/src/round.rs", ROUND),
        ("../Cargo.toml", &package("app", "\n[dependencies]\nshapes = { path = \"../shapes\" }\n\n[workspace]\n")),
        ("lib.rs", "pub fn area() -> u32 {\n    shapes::Square::new(2).area()\n}\n"),
    ]) else {
        return;
    };
    let [lib, round, app] = ["../../shapes/src/lib.rs", "../../shapes/src/round.rs", "lib.rs"].map(|file| {
        let path = project.src.join(file).canonicalize().unwrap();
        Path::new(path.to_str().unwrap().trim_start_matches(r"\\?\")).to_path_buf()
    });
    for state in ["closed", "open"] {
        if state == "open" {
            [&lib, &round, &app].into_iter().for_each(|file| drop(project.server.open(file)));
        }
        for (file, mark, places) in [
            (&lib, "fn |half", &["shapes/src/lib.rs:16", "shapes/src/lib.rs:19"][..]),
            (&lib, "self.|half()", &["shapes/src/lib.rs:16", "shapes/src/lib.rs:19"]),
            (&lib, "    |side: u32,", &["shapes/src/lib.rs:12", "shapes/src/lib.rs:16", "shapes/src/lib.rs:16", "shapes/src/lib.rs:20", "shapes/src/lib.rs:7"]),
            (&round, "square.|area()", &["app/src/lib.rs:2", "shapes/src/lib.rs:15", "shapes/src/round.rs:11"]),
            (&app, "shapes::Square::new(2).|area()", &["app/src/lib.rs:2", "shapes/src/lib.rs:15", "shapes/src/round.rs:11"]),
        ] {
            assert_eq!(renamed(&mut project, file, mark), places, "{state} {mark}");
        }
    }
}

#[test]
fn a_library_is_asked_about_in_the_workspace_that_uses_it() {
    let _lock = lock_indexer_test();
    let (Some(mut first), Some(second)) = (Project::new(&[("lib.rs", "pub fn first() {}\n")]), project()) else { return };
    let app = json!({ "uri": path_to_uri(second.src.parent().unwrap().to_str().unwrap()), "name": "app" });
    first.server.notify(json!({ "method": "workspace/didChangeWorkspaceFolders", "params": { "event": { "added": [app], "removed": [] } } }));
    let src = second.src.join(SHAPES).join("src");
    for (file, mark) in [("round.rs", "Some(|corner("), ("extra.rs", "    |corner(square")] {
        assert_eq!(definition(&mut first, &src.join(file), mark), "round.rs: pub(crate) fn corner(half: u32) -> u32 {", "{file}");
    }
}

#[test]
fn names_in_the_sources_of_the_standard_library_are_known() {
    let _lock = lock_indexer_test();
    let (Some(mut project), Some(library)) = (Project::new(&[("lib.rs", "pub fn first() {}\n")]), sysroot_rust_src()) else { return };
    let files = ["core/src/bool.rs", "alloc/src/vec/mod.rs", "alloc/src/raw_vec/mod.rs", "core/src/option.rs", "core/src/mem/type_info.rs", "alloc/src/slice.rs"];
    let [bool, vec, raw_vec, option, type_info, slice] = files.map(|file| library.join("library").join(file));
    for state in ["closed", "open"] {
        if state == "open" {
            [&bool, &vec, &raw_vec, &option, &type_info, &slice].into_iter().for_each(|file| drop(project.server.open(file)));
        }
        for (file, mark, found) in [
            // `core` has its own prelude.
            (&bool, "-> |Option<T>", "option.rs: pub enum Option<T> {"),
            // Private items, which the index of the library leaves out.
            (&vec, "self.|buf.shrink_to_fit(self.len)", "mod.rs: buf: RawVec<T, A>,"),
            (&vec, "self.buf.shrink_to_fit(self.|len)", "mod.rs: len: usize,"),
            (&vec, "buf: |RawVec<T, A>,", "mod.rs: pub(crate) struct RawVec<T, A: Allocator = Global> {"),
            (&raw_vec, "inner: |RawVecInner<A>,", "mod.rs: struct RawVecInner<A: Allocator = Global> {"),
            // Where a name is declared it stands for that, whether the index has it or not, and whatever else has that name.
            (&raw_vec, "|inner: RawVecInner<A>,", "mod.rs: inner: RawVecInner<A>,"),
            (&raw_vec, "RawVec<T, |A: Allocator", "mod.rs: pub(crate) struct RawVec<T, A: Allocator = Global> {"),
            (&option, "    |None,", "option.rs: None,"),
            (&type_info, "    |DynTrait(DynTrait),", "type_info.rs: DynTrait(DynTrait),"),
            (&slice, "macro_rules! |sort_by_key", "slice.rs: macro_rules! sort_by_key {"),
        ] {
            assert_eq!(definition(&mut project, file, mark), found, "{state} {mark}");
        }
        let (hover, lines) = hover_and_highlights(&mut project, &vec, "self.buf.shrink_to_fit(self.|len)");
        assert_eq!(hover, ["alloc::vec::Vec", "len: usize"], "{state}");
        assert!(lines.len() > 30, "{state} {lines:?}");
        assert_eq!(hover_and_highlights(&mut project, &vec, "    |len: usize,"), (hover, lines), "{state}");
        let (hover, lines) = hover_and_highlights(&mut project, &option, "    |None,");
        assert!(hover == ["core::option::Option", "None"] && lines.len() > 30, "{state} {hover:?} {lines:?}");
        let (hover, _) = hover_and_highlights(&mut project, &slice, "macro_rules! |sort_by_key");
        assert_eq!(hover, ["macro_rules! sort_by_key"], "{state}");
        // Not the user's to edit.
        for mark in ["self.buf.shrink_to_fit(self.|len)", "let |len = self.len"] {
            assert!(asked(&mut project, "rename", &vec, mark).as_str().is_some_and(|error| error.starts_with("Cannot rename external symbol")), "{state} {mark}");
        }
    }
}
