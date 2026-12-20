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
