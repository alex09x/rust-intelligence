/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::lsp::MultiRootWorkspace;
use ridx_format::{normalized_source_hash, IndexWriter};
use std::fs;

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    from: PathBuf,
    to: PathBuf,
    ov: OverlayManager,
    mr: MultiRootWorkspace,
}
const ITEM: &str = "pub struct Item;\n";

#[path = "macro_tests.rs"]
mod macro_tests;

#[path = "buffer_tests.rs"]
mod buffer_tests;

#[path = "route_tests.rs"]
mod route_tests;

#[test]
fn typed_locals_and_record_literals_use_the_right_receiver() {
    let mut f = Fixture::new();
    fs::write(&f.to, "pub struct First { pub value: u32 }\npub struct Second { pub value: u64 }").unwrap();
    let line = "use crate::b::{First,Second}; fn go() { let a = First { value: 1 }; let b: &Second = get(); a.value + b.value; }";
    fs::write(&f.from, line).unwrap();
    f.notify();
    for (name, line_no) in [("a.value", 0), ("b.value", 1)] {
        let mut def = Value::Null;
        f.mr.moves.supplement(&f.at(0, (line.find(name).unwrap() + 2) as u32), &mut def);
        assert_eq!(def["range"]["start"]["line"], line_no, "{name}");
    }
}

#[test]
fn reopening_only_a_consumer_finds_the_edited_module_and_respects_the_buffer() {
    let mut f = Fixture::new();
    f.publish("start", "", "pub struct Draft;");
    let text = "use crate::b::Current as Alias; fn f(v: &Alias) { v. }";
    let file = f.from.to_str().unwrap();
    let uri = path_to_uri(file);
    fs::write(&f.to, "pub struct Current { pub number: u32 }").unwrap();
    f.ov.open_or_update(&uri, file, 1, text.to_owned());
    f.mr.moves.observe(&json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri}}}));
    f.mr.prepare_moves(&f.ov);
    let mut msg = f.at(0, (text.find("v.").unwrap() + 2) as u32);
    msg["method"] = json!("textDocument/completion");
    let mut value = json!({"items":[]});
    f.mr.moves.supplement(&msg, &mut value);
    assert_eq!(value["items"][0]["label"], "number");
    let target = f.to.to_str().unwrap();
    f.ov.open_or_update(&path_to_uri(target), target, 1, "pub struct Current { pub unsaved: u64 }".into());
    f.notify();
    let mut value = json!([]);
    f.mr.moves.supplement(&msg, &mut value);
    assert_eq!(value[0]["label"], "unsaved");
    msg["params"]["minVersion"] = json!(2);
    let mut pinned = json!([]);
    f.mr.moves.supplement(&msg, &mut pinned);
    assert_eq!(pinned, json!([]));
}

#[test]
fn live_members_follow_explicit_imports_until_the_index_catches_up() {
    let mut f = Fixture::new();
    let old = "pub struct Old { pub amount: u32 }\nimpl Old { pub fn score(&self) -> u32 { self.amount } }";
    let new = "pub struct New { pub amount: u64, hidden: u8 }\nimpl New { pub fn points(&self) -> u64 { self.amount } }";
    let client = "use crate::b::New;\nfn run(v: &New) -> u64 { v.points() + v.amount }";
    f.publish("old", "", old);
    fs::write(&f.to, new).unwrap();
    fs::write(&f.from, client).unwrap();
    f.notify();
    let ask = |f: &Fixture, name: &str, method: &str, mut val: Value| {
        let line = client.lines().nth(1).unwrap();
        let mut msg = f.at(1, line.rfind(name).unwrap() as u32);
        msg["method"] = json!(method);
        f.mr.moves.supplement(&msg, &mut val);
        val
    };
    let def = ask(&f, "amount", "textDocument/definition", Value::Null);
    assert_eq!(def["range"]["start"]["character"], 21);
    assert_eq!(ask(&f, "points", "textDocument/definition", Value::Null)["range"]["start"]["line"], 1);
    assert_eq!(ask(&f, "New", "textDocument/definition", Value::Null)["uri"], path_to_uri(f.to.to_str().unwrap()));
    let hover = ask(&f, "amount", "textDocument/hover", Value::Null);
    assert!(hover["contents"]["value"].as_str().unwrap().contains("u64"));
    // A call (`v.points()`) is of a method: the field is offered where none is.
    for (name, expected) in [("amount", vec!["amount", "points"]), ("points", vec!["points"])] {
        let items = ask(&f, name, "textDocument/completion", json!([{"label":"score","kind":2}]));
        let mut labels: Vec<_> = items.as_array().unwrap().iter().map(|v| v["label"].as_str().unwrap()).collect();
        labels.sort_unstable();
        assert_eq!(labels, expected, "{name}");
    }
    let mut refs = json!([]);
    f.mr.moves.supplement(
        &json!({"method":"textDocument/references","params":{"textDocument":{"uri":path_to_uri(f.to.to_str().unwrap())},
        "position":{"line":1,"character":19},"context":{"includeDeclaration":false}}}),
        &mut refs,
    );
    assert_eq!(refs.as_array().unwrap().len(), 1);
    assert_eq!(refs[0]["uri"], path_to_uri(f.from.to_str().unwrap()));
}

#[test]
fn live_members_do_not_bind_shadowed_or_unrelated_receivers() {
    let mut f = Fixture::new();
    fs::write(&f.to, "pub struct Counter { pub value: u32 }").unwrap();
    for text in [
        "fn f(v: &Counter) { v.value; }",
        "use crate::b::Counter; fn f(v: &Counter) { let v = other(); v.value; }",
        "use crate::b::Counter; fn f<Counter>(v: &Counter) { v.value; }",
        "use crate::b::Counter; fn f(v: &Counter) { /* v.value */ }",
    ] {
        fs::write(&f.from, text).unwrap();
        f.notify();
        let mut answer = Value::Null;
        f.mr.moves.supplement(&f.at(0, text.rfind("value").unwrap() as u32), &mut answer);
        assert!(answer.is_null(), "{text}");
    }
}

#[test]
fn a_closed_source_can_lead_to_the_unannounced_new_file() {
    let mut f = Fixture::new();
    f.mr.moves.disk_changed(&f.from, normalized_source_hash(&fs::read(&f.from).unwrap()));
    f.mr.prepare_moves(&f.ov);
    assert!(f.mr.moves.answers(&f.at(1, 6)));
    assert_eq!(f.mr.moves.items[0].to, f.to);
    let changed = "\nuse crate::b::Item;\nimpl Item {}";
    fs::write(&f.from, changed).unwrap();
    f.mr.moves.disk_changed(&f.from, normalized_source_hash(changed.as_bytes()));
    f.mr.prepare_moves(&f.ov);
    assert!(!f.mr.moves.answers(&f.at(1, 6)));
    assert!(f.mr.moves.answers(&f.at(2, 6)));
}

/// Every request on Windows, where the canonical path is not the one a client names, and a linked workspace elsewhere.
#[cfg(unix)]
#[test]
fn a_document_named_through_a_link_is_the_moved_one() {
    let mut f = Fixture::new();
    f.notify();
    let elsewhere = tempfile::tempdir().unwrap();
    let link = elsewhere.path().join("linked");
    std::os::unix::fs::symlink(&f.root, &link).unwrap();
    let mut q = f.at(1, 6);
    q["params"]["textDocument"]["uri"] = json!(path_to_uri(link.join("src/a.rs").to_str().unwrap()));
    assert!(f.mr.moves.answers(&q));
    assert_eq!(f.mr.moves.live_definition(&q).unwrap()["uri"], path_to_uri(f.to.to_str().unwrap()));
}

#[test]
fn a_qualified_use_keeps_the_entire_module_path() {
    let mut f = Fixture::new();
    fs::write(&f.from, "fn run() { let _ = crate::b::Item; }").unwrap();
    f.notify();
    let doc = &f.mr.moves.sources[&f.from].doc;
    assert_eq!(doc.get_path_prefix_at(1, 31).as_deref(), Some("crate::b"));
    assert!(f.mr.moves.answers(&f.at(0, 30)));
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let from = root.join("src/a.rs");
        let to = root.join("src/b.rs");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]\nname='demo'\nversion='1.0.0'\n").unwrap();
        fs::write(root.join("src/lib.rs"), "pub mod a; pub mod b;").unwrap();
        let mut f = Self { _dir: dir, root, from, to, ov: OverlayManager::new(), mr: MultiRootWorkspace::new() };
        f.publish("before", ITEM, "");
        fs::write(&f.from, "use crate::b::Item;\nimpl Item {}").unwrap();
        fs::write(&f.to, ITEM).unwrap();
        f
    }
    fn publish(&mut self, tag: &str, a: &str, b: &str) {
        let snapshots = self.root.join("target/ridx/sources");
        fs::create_dir_all(&snapshots).unwrap();
        let mut w = IndexWriter::new("demo", "1.0.0");
        for (path, text) in [(&self.from, a), (&self.to, b)] {
            let hash = normalized_source_hash(text.as_bytes());
            fs::write(snapshots.join(format!("{hash:016x}.rs")), text).unwrap();
            w.get_or_insert_file(path.to_str().unwrap());
            w.add_file_hash(path.to_str().unwrap(), hash);
        }
        let index = self.root.join("target/ridx").join(format!("{tag}.ridx"));
        w.write_to(&mut fs::File::create(&index).unwrap()).unwrap();
        if self.mr.is_empty() {
            assert!(self.mr.add_root(self.root.clone()));
        } else {
            self.mr.replace_index(&self.root, WorkspaceIndex::open(&index).unwrap()).unwrap();
        }
    }
    fn notify(&mut self) {
        let changes = [&self.from, &self.to].map(|p| json!({"uri":path_to_uri(p.to_str().unwrap()),"type":2}));
        self.mr.moves.observe(&json!({"method":"workspace/didChangeWatchedFiles","params":{"changes":changes}}));
        self.mr.prepare_moves(&self.ov);
    }
    fn at(&self, line: u32, col: u32) -> Value {
        json!({"method":"textDocument/definition","params":{"textDocument":{"uri":path_to_uri(self.from.to_str().unwrap())},"position":{"line":line,"character":col}}})
    }
}

#[test]
fn disk_batch_and_newer_buffer_survive_a_repeated_event_and_intermediate_generation() {
    let mut f = Fixture::new();
    f.notify();
    let q = f.at(1, 6);
    assert!(f.mr.moves.answers(&q));
    let mut status = q.clone();
    status["method"] = json!("ridx/status");
    assert_eq!(f.mr.moves.live_definition(&status).unwrap()["uri"], path_to_uri(f.to.to_str().unwrap()));
    status["params"]["position"] = json!({"line":1,"character":0});
    assert!(f.mr.moves.live_definition(&status).is_none());
    let mut strict = q.clone();
    strict["params"]["minVersion"] = json!(1);
    assert!(!f.mr.moves.answers(&strict));
    let file = f.to.to_str().unwrap();
    f.ov.open_document(&path_to_uri(file), file, 2, format!("// unsaved\n{ITEM}"));
    f.notify();
    f.publish("older", ITEM, "");
    f.mr.prepare_moves(&f.ov);
    assert_eq!(f.mr.moves.items[0].item.position, (2, 12));
    f.ov.close_document(f.to.to_str().unwrap());
    f.notify();
    assert_eq!(f.mr.moves.items[0].item.position, (1, 12));
    f.publish("current", "use crate::b::Item;\nimpl Item {}", ITEM);
    f.mr.prepare_moves(&f.ov);
    assert!(f.mr.moves.items.is_empty());
    assert!(f.mr.moves.sources.is_empty());
}

#[test]
fn imports_must_be_unambiguous_and_the_destination_must_be_a_module() {
    let mut f = Fixture::new();
    for imports in ["use crate::c::Item;", "use crate::b::Item; use crate::c::Item;", "use crate::b::*;", "use crate::b::Item as Other;"] {
        fs::write(&f.from, format!("{imports}\nimpl Item {{}}")).unwrap();
        f.notify();
        assert!(!f.mr.moves.answers(&f.at(1, 6)), "{imports}");
    }
    fs::write(&f.from, "use super::b::{Item};\nimpl Item {}\n// Item\nfn foo<Item>(_: Item) {}\nfn f() { let x = \"Item\"; }").unwrap();
    f.notify();
    assert!(f.mr.moves.answers(&f.at(1, 6)));
    for (line, col) in [(2, 4), (3, 17), (4, 19)] {
        assert!(!f.mr.moves.answers(&f.at(line, col)));
    }
    fs::write(f.root.join("src/lib.rs"), "pub mod a;").unwrap();
    f.notify();
    assert!(!f.mr.moves.answers(&f.at(1, 6)));
}
