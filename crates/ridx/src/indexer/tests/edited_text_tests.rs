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
use crate::live::LiveDb;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use ridx_format::WorkspaceIndex;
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

pub struct Rows<T, const N: usize>(pub [T; N]);

pub fn same<const M: usize>(rows: [u8; M]) -> [u8; M] {
    rows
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

fn lengths<const N: usize>(rows: [u8; N], all: Rows<u16, N>) {
    let row = rows;
    let zero = [0i8; N];
    let whole = all.0;
    let given = same(rows);
}

mod late {
    use super::*;
    fn deeper(deep: inner::Deep) {
        let d = deep.deep;
    }
}
"#;

/// Fields and methods for the crate, for a parent module and for their own module only.
const MEMBERS: &str = r#"pub mod outer {
    pub mod inner {
        pub struct Named {
            pub open: u8,
            pub(crate) wide: u8,
            pub(super) near: u8,
            #[cfg_attr(any(), getter(pub))]
            hidden: u8,
        }
        pub struct Pair(pub u8, pub(crate) u8, pub(super) u8, u8);
        impl Named {
            pub fn open_call(&self) {}
            pub(super) fn near_call(&self) {}
            fn hidden_call(&self) {}
        }
        pub fn own(named: &Named, pair: &Pair) {
            let _ = (named.hidden, pair.3);
            named.hidden_call();
        }
    }
    pub fn parent(named: &inner::Named, pair: &inner::Pair) {
        let _ = (named.near, pair.2);
        named.near_call();
    }
}
pub fn outside(named: &outer::inner::Named, pair: &outer::inner::Pair) {
    let _ = (named.wide, pair.1);
    named.open_call();
}
pub mod beside {
    impl crate::outer::inner::Named {
        fn beside_call(&self) {}
        pub fn called(&self) {
            self.beside_call();
        }
    }
}
pub fn in_a_function() -> u8 {
    struct Local {
        value: u8,
    }
    let local = Local { value: 1 };
    local.value
}
pub enum Kind {
    One,
    Two { two: u8 },
}
pub fn of_an_enum(kind: Kind) {
    drop::<Kind>(kind);
}
"#;

/// A file long enough to be read around the place of a question only.
fn parts() -> String {
    let filler: String = (0..40).map(|n| format!("pub fn filler_{n}() -> u32 {{\n    {n}\n}}\n")).collect();
    let above = "pub struct Thing(u8);\nimpl Thing {\n    pub fn made() -> Thing {\n        Thing(1)\n    }\n}\npub fn above(thing: Thing) -> u8 {\n    fn within(thing: Thing) -> u8 {\n        let second = thing;\n        second.0\n    }\n    let first = thing;\n    within(first)\n}\n";
    format!("{above}{filler}pub mod late {{\n    use super::Thing;\n    pub fn last() -> u8 {{\n        let third = Thing::made();\n        super::above(third)\n    }}\n}}\n")
}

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
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"members\", \"parts\"]\nresolver = \"2\"\n");
    for name in ["app", "members", "parts"] {
        write(&root, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"));
    }
    for (file, text) in [("app/src/lib.rs", LIB), ("app/src/other.rs", OTHER), ("members/src/lib.rs", MEMBERS), ("parts/src/lib.rs", &parts())] {
        write(&root, file, text);
    }
    try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");

    let server = &mut Server::start(&root);
    edits_above_and_inside(server, &root.join("app/src/lib.rs"));
    a_dot_in_front_of_a_member(server, &root.join("app/src/lib.rs"));
    a_type_typed_in_another_file(server, &root);
    a_file_that_no_module_has(server, &root.join("app/src/fresh.rs"));
    members_that_can_be_used(server, &root.join("members/src/lib.rs"));
    places_of_a_saved_file(&root);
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
        for (mark, expected) in [
            ("let |x", "let x: u16"),
            ("let |y", "let y: u32"),
            ("let |z ", "let z: Wrap<u8>"),
            ("let |d", "let d: i8"),
            // The length is a parameter.
            ("let |row", "let row: [u8; N]"),
            ("let |zero", "let zero: [i8; N]"),
            ("let |whole", "let whole: [u16; N]"),
            ("let |given", "let given: [u8; N]"),
        ] {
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
    server.open_with(
        &root.join("app/src/other.rs"),
        &format!("pub struct Fresh {{\n    pub fresh: i64,\n}}\n\n{}", OTHER.replace("{\n", "{\n    pub(crate) more: u8,\n    hidden: u8,\n")),
    );
    let (file, text) = (root.join("app/src/lib.rs"), format!("{LIB}\npub fn fresh(fresh: other::Fresh, far: Far) {{\n    let f = fresh;\n    let o = far.other;\n}}\n"));
    for (mark, expected) in [("let |f", "let f: Fresh"), ("let |o", "let o: u32")] {
        let hover = server.ask("hover", &file, &text, mark);
        assert!(hover["contents"]["value"].as_str().is_some_and(|value| value.contains(expected)), "{mark}: {hover}");
    }
    assert_eq!(members(&server.ask("completion", &file, &text, "far.|other")), ["more", "other"], "as the other text has them");
    let text = text.replace("let f = fresh;", "fresh.");
    assert_eq!(members(&server.ask("completion", &file, &text, "fresh.|\n")), ["fresh"]);
}

/// A new file, before its `mod` is written.
fn a_file_that_no_module_has(server: &mut Server, file: &Path) {
    let text = "struct Fresh {\n    fresh: u8,\n}\n\nimpl Fresh {\n    fn renew(&mut self) {\n        self.fresh = 1;\n    }\n}\n";
    assert_eq!(members(&server.ask("completion", file, text, "self.|fresh")), ["fresh", "renew"]);
}

/// One engine asked about a saved file in turn. It reads the file around the place of the first question.
fn places_of_a_saved_file(root: &Path) {
    // As the server has them from an editor. On Windows the path of a folder that was looked up takes no `/`.
    let sent = |path: &Path| uri_to_path(&path_to_uri(path.to_str().unwrap()));
    let (text, file) = (parts(), sent(&root.join("parts/src/lib.rs")));
    let (index, mut live) = (WorkspaceIndex::open(sent(root)).unwrap(), LiveDb::new());
    for name in ["first", "second", "third"] {
        let at = text.find(&format!("let {name}")).unwrap() as u32 + 4;
        assert_eq!(live.type_at(&index, &file, at, None).map(|ty| ty.display).as_deref(), Some("Thing"), "{name}");
    }
}

/// The same members in the text the index was made of, after an edit in a body and after an item was typed.
fn members_that_can_be_used(server: &mut Server, file: &Path) {
    let texts = [MEMBERS.to_string(), MEMBERS.replace("let local =", "let q = 1; let local ="), format!("pub struct Typed;\n{MEMBERS}")];
    for text in texts {
        for (mark, expected) in [
            ("(named.|hidden, pair.3)", &["called", "hidden", "hidden_call", "near", "near_call", "open", "open_call", "wide"] as &[&str]),
            ("(named.hidden, pair.|3)", &["0", "1", "2", "3"]),
            ("(named.|near, pair.2)", &["called", "near", "near_call", "open", "open_call", "wide"]),
            ("(named.near, pair.|2)", &["0", "1", "2"]),
            ("(named.|wide, pair.1)", &["called", "open", "open_call", "wide"]),
            ("(named.wide, pair.|1)", &["0", "1"]),
            // Private in the module of this `impl`; what is called is no field.
            ("self.|beside_call()", &["beside_call", "called", "open_call"]),
            ("local.|value", &["value"]),
        ] {
            assert_eq!(members(&server.ask("completion", file, &text, mark)), expected, "{mark} in\n{text}");
        }
        let of_kind = text.replace("drop::<Kind>(kind);", "kind.");
        assert_eq!(members(&server.ask("completion", file, &of_kind, "kind.|\n")), Vec::<&str>::new(), "a variant is no field");
    }
}
