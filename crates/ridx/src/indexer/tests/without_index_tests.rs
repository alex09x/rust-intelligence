/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Requests that change an item, while targets that can use it have no index (issue #162): the crate `a` has errors, and what needs it is
//! not compiled. In the texts below each use of an item that a rename has to find has `¹` in front, and one that it can only tell `²`.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::editing::ident::apply_workspace_text_edits_to_content;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

const LIB: &str = "pub fn ¹tested() {}
pub fn ¹tested_here() {}
pub fn ¹tested_in_a_file() {}
pub fn ¹tested_outside() {}
pub fn ¹used_by_c() {}
pub fn ¹used_by_a_script() {}
pub fn not_used() {}
pub struct ¹Made {
    pub ¹size: u8,
}
impl ¹Made {
    pub fn made() -> Self {
        Self { ¹size: 2 }
    }
}
#[test]
fn here() {
    ¹tested_here();
}
#[cfg(test)]
mod tests {
    use super::*;
    fn not_used() {}
    #[test]
    fn test() {
        ¹tested();
        super::¹tested();
        let made = ¹Made { ¹size: 1 };
        assert_eq!(made.¹size, 1);
        a::broken();
        not_used();
    }
}
#[cfg(test)]
mod more;
#[cfg(not(test))]
pub fn unused() {}
";

const FILES: [(&str, &str); 11] = [
    ("a/src/lib.rs", "pub fn broken() -> u8 {\n    \"text\"\n}\n"),
    ("b/src/lib.rs", LIB),
    ("b/src/more.rs", "use crate::¹tested_in_a_file;\n#[test]\nfn more() {\n    ¹tested_in_a_file();\n    crate::¹tested_in_a_file();\n}\n"),
    ("b/tests/all.rs", "#[path = \"../shared/common.rs\"]\nmod common;\ninclude!(\"body.inc\");\n#[test]\nfn all() {\n    b::¹tested_outside();\n    a::broken();\n}\n"),
    ("b/tests/body.inc", "fn body() {\n    b::²tested_outside();\n}\n"),
    ("b/shared/common.rs", "pub fn common() {\n    b::¹tested_outside();\n}\n"),
    ("c/src/main.rs", "mod part;\nfn main() {\n    part::run();\n}\n"),
    ("c/src/part.rs", "use b::²used_by_c;\npub fn run() {\n    ²used_by_c();\n    a::broken();\n}\n"),
    ("d/build.rs", "mod parts;\nfn main() {\n    parts::run();\n}\n"),
    ("d/parts/mod.rs", "pub fn run() {\n    b::²used_by_a_script();\n    a::broken();\n}\n"),
    ("d/src/lib.rs", "pub fn d() {}\n"),
];

fn plain(text: &str) -> String {
    text.replace(['¹', '²'], "")
}

struct Workspace {
    server: Server,
    root: PathBuf,
    _dir: TestDir,
}

impl Workspace {
    fn new() -> Option<Self> {
        Self::with(&[])
    }

    /// One in which `more` are the texts of these files.
    fn with(more: &[(&str, String)]) -> Option<Self> {
        let driver = find_driver_binary()?;
        let dir = new_test_dir("ridx_without_index");
        let root = dir.0.canonicalize().unwrap().join("ws");
        write(&root, "Cargo.toml", "[workspace]\nresolver = \"2\"\nmembers = [\"a\", \"b\", \"c\", \"d\"]\n");
        let uses = |name: &str| format!("{name} = {{ path = \"../{name}\" }}\n");
        let both = uses("a") + &uses("b");
        let packages =
            [("a", String::new()), ("b", format!("[dev-dependencies]\n{}", uses("a"))), ("c", format!("[dependencies]\n{both}")), ("d", format!("[build-dependencies]\n{both}"))];
        for (name, rest) in packages {
            write(&root, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}"));
        }
        for (file, text) in FILES {
            write(&root, file, &plain(text));
        }
        more.iter().for_each(|(file, text)| write(&root, file, text));
        try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");
        Some(Self { server: Server::start(&root), root, _dir: dir })
    }

    /// The answer to `method` at `|` in `mark`, a part of the library.
    fn ask(&mut self, method: &str, mark: &str, new_name: &str) -> Value {
        let (line, character) = place(&plain(LIB), mark);
        let uri = path_to_uri(self.root.join("b/src/lib.rs").to_str().unwrap());
        self.server.send(json!({ "method": method, "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": character }, "newName": new_name } }))
    }

    fn below(&self, uri: &str) -> String {
        let file = ridx_format::canonicalize_best_effort(Path::new(&uri_to_path(uri)));
        file.strip_prefix(ridx_format::canonicalize_best_effort(&self.root)).unwrap().display().to_string().replace('\\', "/")
    }
}

#[test]
fn a_rename_finds_the_uses_in_code_without_an_index() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = Workspace::new() else { return };
    for (name, mark) in [
        ("tested", "pub fn |tested()"),
        ("tested_here", "pub fn |tested_here()"),
        ("tested_in_a_file", "pub fn |tested_in_a_file()"),
        ("tested_outside", "pub fn |tested_outside()"),
        ("used_by_c", "pub fn |used_by_c()"),
        ("used_by_a_script", "pub fn |used_by_a_script()"),
        ("size", "pub |size:"),
        ("Made", "pub struct |Made"),
        ("Made", "-> |Self"),
    ] {
        let answer = ws.ask("textDocument/rename", mark, "renamed");
        let result = &answer["result"];
        let documents =
            result["documentChanges"].as_array().into_iter().flatten().map(|document| (document["textDocument"]["uri"].as_str().unwrap().to_string(), &document["edits"]));
        let changes: BTreeMap<String, &Value> = documents.chain(result["changes"].as_object().into_iter().flatten().map(|(uri, edits)| (uri.clone(), edits))).collect();
        let changes: BTreeMap<String, &Value> = changes.into_iter().map(|(uri, edits)| (ws.below(&uri), edits)).collect();
        for (file, text) in FILES {
            let edits = changes.get(file).and_then(|edits| edits.as_array()).cloned().unwrap_or_default();
            let expected = plain(&replace_name(text, name));
            assert_eq!(apply_workspace_text_edits_to_content(&plain(text), &edits).unwrap(), expected, "{name} in {file}: {answer}");
        }
        let told: Vec<String> = std::mem::take(&mut ws.server.shown);
        let left = match name {
            "used_by_c" => Some(("c/src/part.rs:1, c/src/part.rs:3", "`c` of c")),
            "tested_outside" => Some(("b/tests/body.inc:2", "`all` of b")),
            "used_by_a_script" => Some(("d/parts/mod.rs:2", "`build-script-build` of d")),
            _ => None,
        };
        let is_told = |(places, target): (&str, &str)| {
            let is_it = |told: &String| told.contains(&format!("there: {places}. ")) && told.contains(target) && told.ends_with("They need `a`, which was not compiled.");
            told.len() == 1 && told.iter().all(is_it)
        };
        assert!(left.map_or(told.is_empty(), is_told), "{name}: {told:?}");
    }
}

/// This one asks for no index of its tests, and that is no reason to take them for compiled.
#[test]
fn a_package_that_has_no_tests_beside_one_whose_tests_have_no_index() {
    let _lock = lock_indexer_test();
    let lib = "pub fn ¹limit() {}\n#[cfg(test)]\nmod tests {\n    fn one() {\n        super::¹limit()\n    }\n}\n";
    let members = "[workspace]\nresolver = \"2\"\nmembers = [\"a\", \"b\", \"e\"]\n".to_string();
    let manifest = "[package]\nname = \"e\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\ntest = false\n".to_string();
    let Some(mut ws) = Workspace::with(&[("Cargo.toml", members), ("e/Cargo.toml", manifest), ("e/src/lib.rs", plain(lib))]) else { return };
    let uri = path_to_uri(ws.root.join("e/src/lib.rs").to_str().unwrap());
    for mark in ["pub fn |limit", "super::|limit"] {
        let (line, character) = place(&plain(lib), mark);
        let params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character }, "newName": "renamed" });
        let answer = ws.server.send(json!({ "method": "textDocument/rename", "params": params }));
        let changes = answer["result"]["changes"].as_object().unwrap_or_else(|| panic!("{mark}: {answer}"));
        assert_eq!(changes.keys().map(|uri| ws.below(uri)).collect::<Vec<_>>(), ["e/src/lib.rs"], "{mark}");
        let edits = changes.values().next().unwrap().as_array().unwrap();
        assert_eq!(apply_workspace_text_edits_to_content(&plain(lib), edits).unwrap(), replace_name(lib, "limit"), "{mark}: {answer}");
    }
}

/// `text` with `renamed` for the uses of `name` that are marked.
fn replace_name(text: &str, name: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('¹') {
        let (before, marked) = (&rest[..at], &rest[at + '¹'.len_utf8()..]);
        let end = marked.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(marked.len());
        out.push_str(before);
        out.push_str(if &marked[..end] == name { "renamed" } else { &marked[..end] });
        rest = &marked[end..];
    }
    out + rest
}

#[test]
fn safe_delete_tells_the_targets_without_an_index_that_have_the_name() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = Workspace::new() else { return };
    let cases = [
        ("tested", "b/src/lib.rs:26 b/src/lib.rs:27", "b"),
        ("tested_here", "b/src/lib.rs:18", "b"),
        ("tested_in_a_file", "b/src/more.rs:1 b/src/more.rs:4 b/src/more.rs:5", "b"),
        ("tested_outside", "b/shared/common.rs:2 b/tests/all.rs:6 b/tests/body.inc:2", "all"),
        ("used_by_c", "c/src/part.rs:1 c/src/part.rs:3", "c c"),
        ("used_by_a_script", "d/parts/mod.rs:2", "build-script-build"),
        ("not_used", "b/src/lib.rs:23 b/src/lib.rs:31", "b"),
    ];
    for (name, places, targets) in cases {
        let answer = ws.ask("ridx/safeDelete", &format!("pub fn |{name}()"), "")["result"].clone();
        assert_eq!((answer["refused"].as_bool(), answer["reason"].as_str()), (Some(true), Some("notIndexed")), "{name}: {answer}");
        let uses = answer["remainingUses"].as_array().unwrap().iter();
        let mut found: Vec<String> = uses.map(|of| format!("{}:{}", ws.below(of["uri"].as_str().unwrap()), of["range"]["start"]["line"].as_u64().unwrap() + 1)).collect();
        found.sort();
        let of: Vec<&str> = answer["targets"].as_array().unwrap().iter().map(|of| of["target"].as_str().unwrap()).collect();
        assert_eq!((found.join(" "), of.join(" ")), (places.to_string(), targets.to_string()), "{name}");
    }
    let answer = ws.ask("ridx/safeDelete", "pub fn |unused()", "")["result"].clone();
    assert!(answer["edit"].is_object(), "nothing has the name: {answer}");
}

/// The use in the tests stands now where the index has the one in the crate itself: at that line and column of a file that is not open.
#[test]
fn a_rename_finds_a_use_that_moved_on_disk() {
    let _lock = lock_indexer_test();
    let (test, known) = ("#[test]\nfn test() {\n    crate::tested();\n}\n", "pub fn part() {\n    crate::tested();\n}\n");
    let swapped = |text: &str| text.replace("#[test]\nfn", "#[test] fn");
    for (before, now) in [(format!("{test}{known}"), format!("\n\n\n\n{test}{known}")), (format!("{known}{test}"), swapped(&format!("\n{test}{known}")))] {
        let Some(mut ws) = Workspace::with(&[("b/src/lib.rs", plain(LIB) + "mod part;\n"), ("b/src/part.rs", before)]) else { return };
        write(&ws.root, "b/src/part.rs", &now);
        let answer = ws.ask("textDocument/rename", "pub fn |tested()", "renamed");
        let edits = answer["result"].to_string().matches("renamed").count();
        assert_eq!(edits, 5, "the declaration, two uses in the tests of the crate and two in the file: {answer}");
    }
}
