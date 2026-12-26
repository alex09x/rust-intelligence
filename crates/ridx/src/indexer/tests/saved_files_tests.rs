/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What is asked for while files that were saved are not in the index yet: references, callers and implementations. Nobody has the files open, and
//! the answers are those that the index gives later.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::protocol::path_to_uri;
use serde_json::{json, Value};
use std::path::Path;

const TASKS: &str = "pub fn run(n: u32) -> u32 {
    n
}

#[derive(Clone)]
pub struct Task {
    pub left: u32,
}

impl Task {
    pub fn step(&self, n: u32) -> u32 {
        self.left + n
    }
}

pub trait Work {
    fn work(&self) -> u32;
}

impl Work for Task {
    fn work(&self) -> u32 {
        self.left
    }
}

pub struct Rest;

pub fn shadow() {}
";
const USES: &str = "use crate::tasks::{run, Task, Work};

pub fn first() -> u32 {
    run(1)
}

pub fn second(task: &Task) -> u32 {
    run(2) + task.step(3)
}

pub struct Mine;

impl Work for Mine {
    fn work(&self) -> u32 {
        7
    }
}
";
const OTHER_CRATE: &str = "use one::tasks::{run, Work};

pub fn outside(x: &dyn Work) -> u32 {
    run(9) + x.work()
}
";
const OTHER_CRATE_SAVED: &str = "use one::fresh::{own as mine, Other};
use one::tasks::{Task, Work};

pub fn outside(x: &dyn Work) -> u32 {
    one::tasks::run(one::fresh::own()) + x.work()
}

pub fn beside(task: &Task) -> u32 {
    drop(Other::made());
    mine() + task.more()
}

pub fn third(task: &trio::Task) -> u32 {
    task.more() + trio::most()
}

pub fn both(task: &trio::Task<Task>) -> u32 {
    task.more()
}

pub fn wide(task: &trio::Task<u16>) -> u32 {
    task.size()
}

pub fn done(rest: &one::tasks::Rest) -> u32 {
    rest.work()
}

pub fn turned() -> u32 {
    use trio as one;
    one::fresh::own()
}
";
const THIRD_CRATE_SAVED: &str = "pub struct Task<T = ()>(pub T);

impl<T> Task<T> {
    pub fn more(&self) -> u32 {
        3
    }
}

impl Task<u8> {
    pub fn size(&self) -> u32 {
        8
    }
}

impl Task<u16> {
    pub fn size(&self) -> u32 {
        16
    }
}

pub fn most() -> u32 {
    9
}

pub mod fresh {
    pub fn own() -> u32 {
        5
    }
}
";
/// A module that the index does not have.
const FRESH: &str = "use crate::tasks::{run as go, run, Task, Work};

pub fn fresh(task: &Task) -> u32 {
    run(task.step(6)) + own() + go(1)
}

pub fn own() -> u32 {
    1
}

#[derive(Clone, Debug)]
pub struct Other(u32);

impl Other {
    pub fn made() -> Self {
        Self(own())
    }
}

impl Work for Other {
    fn work(&self) -> u32 {
        run(self.0)
    }
}

impl Work for crate::tasks::Rest {
    fn work(&self) -> u32 {
        fn within() -> u32 {
            8
        }
        within()
    }
}

impl Work for (u8, u8) {
    fn work(&self) -> u32 {
        9
    }
}

impl Task {
    pub fn more(&self) -> u32 {
        own()
    }
}

pub enum Shade {
    Dark(u32),
    Light,
}

impl Iterator for Shade {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        None
    }
}

#[cfg(elsewhere)]
pub fn far() {}
";

/// The places that are asked about, each in the file where they are after the save.
const PLACES: [(&str, &str); 33] = [
    ("one/src/tasks.rs", "pub fn |run("),
    ("one/src/tasks.rs", "pub struct |Task"),
    ("one/src/tasks.rs", "pub fn |step("),
    ("one/src/tasks.rs", "pub trait |Work"),
    ("one/src/tasks.rs", "pub trait Work {\n    fn |work"),
    ("one/src/uses.rs", "pub fn |fourth"),
    ("one/src/uses.rs", "crate::fresh::|fresh"),
    ("one/src/uses.rs", "task.|more()"),
    ("one/src/fresh.rs", "pub fn |fresh"),
    ("one/src/fresh.rs", "pub fn |own"),
    ("one/src/fresh.rs", "    |run(task"),
    ("one/src/fresh.rs", "task.|step"),
    ("one/src/fresh.rs", "pub struct |Other"),
    ("one/src/fresh.rs", "pub fn |made"),
    ("one/src/fresh.rs", "impl |Work"),
    ("one/src/fresh.rs", "for Other {\n    fn |work"),
    ("one/src/fresh.rs", "pub fn |more"),
    ("one/src/fresh.rs", "fn |next"),
    ("two/src/lib.rs", "fresh::|own()"),
    ("two/src/lib.rs", "{own as |mine"),
    ("two/src/lib.rs", "    |mine()"),
    ("two/src/lib.rs", "Other::|made()"),
    ("two/src/lib.rs", "rest.|work()"),
    ("two/src/lib.rs", "task.|more()"),
    ("two/src/lib.rs", "x.|work()"),
    ("two/src/lib.rs", "trio::Task) -> u32 {\n    task.|more"),
    ("two/src/lib.rs", "trio::Task<Task>) -> u32 {\n    task.|more"),
    ("two/src/lib.rs", "as one;\n    one::fresh::|own"),
    ("three/src/lib.rs", "fn |own"),
    ("three/src/lib.rs", "fn |more"),
    ("three/src/lib.rs", "fn |most"),
    ("one/tests/api.rs", "fn |api"),
    ("one/tests/api.rs", "one::uses::|first"),
];

/// The answers of `server` about the place `mark` in `file`: where each points to, with the function that a call is in.
fn answers(server: &mut Server, root: &Path, file: &str, mark: &str) -> Vec<(&'static str, Vec<String>)> {
    let file = root.join(file);
    let (line, character) = place(&std::fs::read_to_string(&file).unwrap(), mark);
    let (uri, context) = (path_to_uri(file.to_str().unwrap()), json!({ "includeDeclaration": true }));
    let at = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character }, "context": context, "newName": "renamed" });
    let list = |answer: Value| answer["result"].as_array().cloned().unwrap_or_else(|| panic!("{mark}: {answer}"));
    let shown = |uri: &Value, range: &Value| {
        let of = uri.as_str().unwrap().rsplit_once("/ws/").unwrap().1;
        format!("{of}:{}:{}-{}", range["start"]["line"].as_u64().unwrap() + 1, range["start"]["character"], range["end"]["character"])
    };
    let mut all: Vec<(&str, Vec<String>)> = Vec::new();
    for method in ["textDocument/references", "textDocument/implementation"] {
        let found = list(server.send(json!({ "method": method, "params": at })));
        all.push((method, found.iter().map(|one| shown(&one["uri"], &one["range"])).collect()));
    }
    let items = list(server.send(json!({ "method": "textDocument/prepareCallHierarchy", "params": at })));
    all.push(("textDocument/prepareCallHierarchy", items.iter().map(|item| format!("{} {}", item["name"], shown(&item["uri"], &item["selectionRange"]))).collect()));
    for (method, end) in [("callHierarchy/incomingCalls", "from"), ("callHierarchy/outgoingCalls", "to")] {
        let calls = items.iter().flat_map(|item| list(server.send(json!({ "method": method, "params": { "item": item } })))).collect::<Vec<_>>();
        let ranges = |call: &Value| {
            let item = &call[end];
            let name = format!("{} {}", item["name"], shown(&item["uri"], &item["selectionRange"]));
            call["fromRanges"].as_array().unwrap().iter().map(|range| format!("{name} at {}:{}", range["start"]["line"], range["start"]["character"])).collect::<Vec<_>>()
        };
        all.push((method, calls.iter().flat_map(ranges).collect()));
    }
    let answer = server.send(json!({ "method": "textDocument/rename", "params": at }));
    let places = |(uri, edits): (&String, &Value)| edits.as_array().unwrap().iter().map(|edit| shown(&json!(uri), &edit["range"])).collect::<Vec<_>>();
    let edits = answer["result"]["changes"].as_object().into_iter().flatten().flat_map(places);
    all.push(("textDocument/rename", edits.chain(answer["error"].is_object().then(|| "refused".to_string())).collect()));
    all.iter_mut().for_each(|(_, found)| found.sort());
    all
}

/// Searches for symbols: by a whole name, a part of it and a path.
const SEARCHES: [&str; 22] = [
    "own",
    "fresh",
    "more",
    "Other",
    "fourth",
    "far",
    "work",
    "Task",
    "inner",
    "api",
    "Light",
    "gone",
    "Ot",
    "fou",
    "sha",
    "within",
    "withi",
    "work::within",
    "fresh::own",
    "fresh::Own",
    "Other::made",
    "one::uses::fourth",
];

/// What a search finds in the workspace: the name, the kind, the place and the container of each. `far` is in no index. A new target is no crate before
/// it is compiled.
fn symbols(server: &mut Server, query: &str) -> Vec<String> {
    let answer = server.send(json!({ "method": "workspace/symbol", "params": { "query": query } }));
    let found = answer["result"].as_array().unwrap_or_else(|| panic!("{query}: {answer}")).iter().filter(|item| item["location"]["uri"].as_str().unwrap().contains("/ws/"));
    let shown = |item: &Value| {
        let (uri, start) = (item["location"]["uri"].as_str().unwrap(), &item["location"]["range"]["start"]);
        format!("{} {} {} {}:{}:{}", item["name"], item["kind"], item["containerPath"], uri.rsplit_once("/ws/").unwrap().1, start["line"], start["character"])
    };
    let mut all: Vec<String> = found.map(shown).filter(|item| !item.contains("\"far\"") && !item.starts_with("\"api\" 4")).collect();
    all.sort();
    all
}

#[test]
fn what_is_asked_before_a_saved_file_is_indexed_is_as_after_it() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_saved_files");
    let root = dir.0.canonicalize().unwrap().join("ws");
    let index = || try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");
    let package = |name: &str, rest: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}");
    write(&root, "Cargo.toml", "[workspace]\nresolver = \"2\"\nmembers = [\"one\", \"two\", \"three\"]\n");
    write(&root, "one/Cargo.toml", &package("one", ""));
    write(&root, "two/Cargo.toml", &package("two", "\n[dependencies]\none = { path = \"../one\" }\ntrio = { package = \"three\", path = \"../three\" }\n"));
    write(&root, "three/Cargo.toml", &package("three", ""));
    // It has a type of the same name as `one`, and both get a function of one name.
    write(&root, "three/src/lib.rs", "pub struct Task<T = ()>(pub T);\n");
    let lib = "pub mod tasks;\npub mod uses;\n";
    let gone = "impl Iterator for crate::tasks::Task {\n    type Item = u32;\n    fn next(&mut self) -> Option<u32> {\n        gone()\n    }\n}\npub fn gone() -> Option<u32> {\n    Some(crate::tasks::run(30))\n}\n";
    let with_gone = format!("{lib}pub mod gone;\n");
    for (file, text) in [("one/src/lib.rs", &*with_gone), ("one/src/gone.rs", gone), ("one/src/tasks.rs", TASKS), ("one/src/uses.rs", USES), ("two/src/lib.rs", OTHER_CRATE)] {
        write(&root, file, text);
    }
    index();
    let mut server = Server::start(&root);
    // What the server read for these is of the files before the save.
    for (file, mark) in &PLACES[..5] {
        answers(&mut server, &root, file, mark);
    }

    let implemented = "impl Work for Task {\n    fn work(&self) -> u32 {\n        self.left\n    }\n}\n";
    let moved = format!("\npub mod inner {{\n    use super::{{Task, Work}};\n\n{}}}\n", implemented.lines().map(|line| format!("    {line}\n")).collect::<String>());
    let calls = "\npub fn fourth(task: &Task) -> u32 {\n    crate::fresh::fresh(task) + task.more() + run(4)\n}\n\n#[cfg(elsewhere)]\npub fn far() -> u32 {\n    run(11)\n}\n";
    let saved = [
        ("one/src/lib.rs", format!("{lib}pub mod fresh;\n"), 2),
        ("one/src/fresh.rs", FRESH.to_string(), 1),
        ("one/src/tasks.rs", format!("// More\n// lines.\n{}{moved}", TASKS.replace(implemented, "").replace("(Clone)", "(Clone, Debug)")), 2),
        ("one/src/uses.rs", USES.replace("run(2) + ", "").replace("Work for Mine", "Work for Box<Mine>") + calls, 2),
        ("two/src/lib.rs", OTHER_CRATE_SAVED.to_string(), 2),
        ("three/src/lib.rs", THIRD_CRATE_SAVED.to_string(), 2),
        ("one/tests/api.rs", "use one::tasks::run;\n\n#[test]\nfn api() {\n    assert_eq!(run(20), one::uses::first());\n}\n".to_string(), 1),
    ];
    saved.iter().for_each(|(file, text, _)| write(&root, file, text));
    std::fs::remove_file(root.join("one/src/gone.rs")).unwrap();
    let changes: Vec<Value> = saved.iter().map(|(file, _, kind)| json!({ "uri": path_to_uri(root.join(file).to_str().unwrap()), "type": kind })).collect();
    server.notify(json!({ "method": "workspace/didChangeWatchedFiles", "params": { "changes": changes } }));
    let before = PLACES.map(|(file, mark)| answers(&mut server, &root, file, mark));
    let found = SEARCHES.map(|query| symbols(&mut server, query));
    // Which of the two `size` a call means is not known yet, and so none is told.
    let of_size = answers(&mut server, &root, "three/src/lib.rs", "Task<u8> {\n    pub fn |size");
    assert_eq!(of_size[0].1, ["three/src/lib.rs:10:11-15"]);

    index();
    let mut server = Server::start(&root);
    for ((file, mark), before) in PLACES.into_iter().zip(before) {
        assert_eq!(before, answers(&mut server, &root, file, mark), "{file}: {mark}");
        assert!(!before[0].1.is_empty(), "{file}: {mark}");
    }
    for (query, before) in SEARCHES.into_iter().zip(found) {
        assert_eq!(before, symbols(&mut server, query), "{query}");
        assert!(!before.is_empty() || ["far", "gone", "withi"].contains(&query), "{query}");
    }

    // One look at the files serves the questions of a second. What nobody reported is seen after that, and what was reported at once.
    let uses = root.join("one/src/uses.rs");
    let called = |server: &mut Server| answers(server, &root, PLACES[0].0, PLACES[0].1)[0].1.len();
    let add = |name: &str| std::fs::write(&uses, std::fs::read_to_string(&uses).unwrap() + &format!("\npub fn {name}() -> u32 {{\n    run(12)\n}}\n")).unwrap();
    let known = called(&mut server);
    add("unreported");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(called(&mut server), known + 1);
    add("reported");
    server.notify(json!({ "method": "workspace/didChangeWatchedFiles", "params": { "changes": [{ "uri": path_to_uri(uses.to_str().unwrap()), "type": 2 }] } }));
    assert_eq!(called(&mut server), known + 2);
}
