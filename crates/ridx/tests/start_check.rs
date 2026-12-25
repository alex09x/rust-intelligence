/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a server does with the index it finds on disk: takes it as current only once it compared it with the files
//! (issue #93), has the libraries it was compiled against built again when they are gone, says which files it is older than
//! (issue #119), and deletes the indexes of other states of the workspace that nothing used for long.

use ridx::indexer::{find_driver_binary, try_run_indexing, IndexBuilder, IndexOptions};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

struct Server {
    child: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
    id: u64,
}

impl Server {
    fn start(root: &Path, cache: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ridx"))
            .arg("lsp")
            .current_dir(root)
            .env("RIDX_CACHE_DIR", cache)
            // A save is not kept for the next ones.
            .env("RIDX_REINDEX_ON_SAVE", "1")
            // What a terminal of the user can have.
            .env("CARGO_TERM_COLOR", "always")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (to, from) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let mut server = Server { child, to, from, id: 0 };
        let uri = ridx::lsp::protocol::path_to_uri(root.to_str().unwrap());
        server.ask("initialize", json!({ "capabilities": {}, "workspaceFolders": [{ "uri": uri, "name": "w" }] }));
        server.send(json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));
        server
    }

    fn send(&mut self, msg: Value) {
        let body = msg.to_string();
        write!(self.to, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.to.flush().unwrap();
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert!(self.from.read_line(&mut line).unwrap() > 0, "the server ended");
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.strip_prefix("Content-Length:") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            self.from.read_exact(&mut body).unwrap();
            let msg: Value = serde_json::from_slice(&body).unwrap();
            if msg["id"] == id && msg.get("method").is_none() {
                return msg["result"].clone();
            }
        }
    }

    fn root_status(&mut self) -> Value {
        self.ask("ridx/status", json!({}))["roots"][0].clone()
    }

    /// The status once nothing is pending.
    fn settled(&mut self) -> Value {
        self.status_when(|status| status["pendingChanges"] == false && status["building"] == false)
    }

    fn status_when(&mut self, is_it: impl Fn(&Value) -> bool) -> Value {
        let started = Instant::now();
        loop {
            let status = self.root_status();
            if is_it(&status) {
                return status;
            }
            assert!(started.elapsed() < Duration::from_secs(120), "{status}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Writes `file` and reports it, as an editor does that watches the files.
    fn write(&mut self, file: &Path, text: &str) {
        std::fs::write(file, text).unwrap();
        let uri = ridx::lsp::protocol::path_to_uri(file.to_str().unwrap());
        self.send(json!({ "jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles", "params": { "changes": [{ "uri": uri, "type": 2 }] } }));
    }

    /// The status once an index of `text` is loaded, the one that `file` gets. A run can begin and end between two looks at the status.
    fn save(&mut self, file: &Path, text: &str) -> Value {
        let before = self.root_status()["generation"].clone();
        self.write(file, text);
        self.status_when(|status| status["generation"] != before && status["pendingChanges"] == false && status["building"] == false)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn test_a_file_changed_without_a_server_is_indexed_on_start() {
    if find_driver_binary().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (root, cache) = (dir.join("w"), dir.join("cache"));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"w\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n").unwrap();
    let write = |more: &str| {
        let text = format!("{more}pub fn first() -> u32 {{\n    1\n}}\n#[cfg(feature = \"extra\")]\npub fn behind() -> u32 {{\n    first()\n}}\n");
        std::fs::write(root.join("src/lib.rs"), text).unwrap();
    };
    write("");
    let options = IndexOptions { path: root.clone(), all_features: true, builder: Some(IndexBuilder::Cargo), cache_dir: Some(cache.clone()), ..Default::default() };
    try_run_indexing(options).expect("index");
    let manifest = || std::fs::read(root.join("target/ridx/ridx_manifest.json")).unwrap();
    let published = manifest();
    let uri = ridx::lsp::protocol::path_to_uri(root.join("src/lib.rs").to_str().unwrap());
    let references = |server: &mut Server, line: u32| {
        let params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": 8 }, "context": { "includeDeclaration": false } });
        let found = server.ask("textDocument/references", params);
        found.as_array().into_iter().flatten().map(|r| r["range"]["start"]["line"].as_u64().unwrap()).collect::<Vec<_>>()
    };

    // Nothing changed: the check loads nothing.
    let mut server = Server::start(&root, &cache);
    let before = server.root_status();
    let after = server.settled();
    let log = std::fs::read_to_string(root.join("target/ridx/reindex.log")).unwrap_or_default();
    assert!(manifest() == published, "nothing is published: {log}");
    assert_eq!(after["generation"], before["generation"], "{log}");
    assert_eq!(references(&mut server, 0), [5]);
    drop(server);

    // Two lines and a call more, written while no server runs. The feature the index was built with stays on.
    write("pub fn second() -> u32 {\n    first()\n}\n");
    let mut server = Server::start(&root, &cache);
    assert_eq!(server.root_status()["pendingChanges"], true, "not compared yet");
    server.settled();
    assert_eq!(references(&mut server, 3), [1, 8]);
    let now: Value = serde_json::from_slice(&manifest()).unwrap();
    assert_eq!(now["all_features"], true);
}

/// `target/ridx_cargo` takes gigabytes and gets deleted. The diagnostics of a buffer then named libraries that are gone in
/// place of its errors; the request waits now for the run that builds them.
#[test]
fn test_a_diagnostic_request_has_libraries_that_are_gone_built_again() {
    if find_driver_binary().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (root, cache) = (dir.join("w"), dir.join("cache"));
    for (name, dependency, text) in [("base", "", "pub fn base() -> u32 {\n    1\n}\n"), ("app", "base = { path = \"../base\" }\n", "")] {
        std::fs::create_dir_all(root.join(name).join("src")).unwrap();
        std::fs::write(root.join(name).join("Cargo.toml"), format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependency}"))
            .unwrap();
        std::fs::write(root.join(name).join("src/lib.rs"), text).unwrap();
    }
    std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"base\", \"app\"]\nresolver = \"2\"\n").unwrap();
    let app = root.join("app/src/lib.rs");
    std::fs::write(&app, "pub fn app() -> u32 {\n    base::base()\n}\n").unwrap();
    try_run_indexing(IndexOptions { path: root.clone(), builder: Some(IndexBuilder::Cargo), cache_dir: Some(cache.clone()), ..Default::default() }).expect("index");

    let mut server = Server::start(&root, &cache);
    server.settled();
    // Something can be put there while it goes.
    let is_gone = (0..100).any(|_| std::fs::remove_dir_all(root.join("target/ridx_cargo")).is_ok() || !root.join("target/ridx_cargo").exists());
    assert!(is_gone);
    let uri = ridx::lsp::protocol::path_to_uri(app.to_str().unwrap());
    let typed = "pub fn app() -> bool {\n    base::base()\n}\n";
    server.send(json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri, "languageId": "rust", "version": 1, "text": typed } } }));
    let asked = Instant::now();
    let pull = json!({ "textDocument": { "uri": uri }, "minVersion": 1, "minVersionTimeoutMs": 120_000 });
    let answer = server.ask("textDocument/diagnostic", pull);
    let codes: Vec<&str> = answer["items"].as_array().into_iter().flatten().map(|d| d["code"].as_str().unwrap_or("none")).collect();
    let log = std::fs::read_to_string(root.join("target/ridx/reindex.log")).unwrap_or_default();
    assert_eq!(codes, ["E0308"], "{answer} after {:?}: {log}", asked.elapsed());
    assert!(root.join("target/ridx_cargo").is_dir(), "{log}");
}

/// An index stayed for each `Cargo.lock`, set of features and compiler a workspace ever had: 37 of them, and 5 GB, in the
/// one of ridx itself. The command deletes the unused ones at its end, the server when it has the index of a run.
#[test]
fn test_an_unused_index_goes_after_a_run() {
    if find_driver_binary().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (root, cache) = (dir.join("w"), dir.join("cache"));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"w\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn first() -> u32 {\n    1\n}\n").unwrap();
    let index = |clean: &str| {
        let mut run = Command::new(env!("CARGO_BIN_EXE_ridx"));
        let out = run.args(["index", "--builder", "cargo"]).arg(&root).env("RIDX_CACHE_DIR", &cache).env("RIDX_CLEAN", clean).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{said}");
        said
    };
    index("");
    let unused = root.join("target/ridx/variants/dev-00000000000000aa");
    let leave = || {
        std::fs::create_dir_all(&unused).unwrap();
        let used = std::fs::File::create(unused.join("last_used")).unwrap();
        used.set_modified(std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60)).unwrap();
        // Looked through today already, by the run before.
        std::fs::remove_file(root.join("target/ridx/last_cleaned")).unwrap();
    };

    leave();
    assert!(!index("0").contains("deleted") && unused.is_dir());
    assert!(index("").contains("deleted 1 index not used for 7 days"));
    assert!(!unused.exists());

    leave();
    let mut server = Server::start(&root, &cache);
    server.settled();
    let started = Instant::now();
    while unused.exists() {
        assert!(started.elapsed() < Duration::from_secs(60), "the server leaves it");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(root.join("target/ridx/last_cleaned").is_file());
}

/// The run after a syntax error ends well: the crate keeps the index of the text before. Nothing said so, and a list of
/// references looked complete (issue #119). With a manifest that Cargo cannot read, nothing is compiled, and the run failed.
#[test]
fn test_the_status_names_the_files_that_the_index_is_older_than() {
    if find_driver_binary().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (root, cache) = (dir.join("w"), dir.join("cache"));
    let manifest = |name: &str, more: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{more}");
    for (name, more, text) in [
        ("base", "", "pub mod part;\npub fn base() -> u32 {\n    1\n}\n"),
        ("app", "\n[dependencies]\nbase = { path = \"../base\" }\n", "pub fn app() -> u32 {\n    base::base()\n}\n"),
    ] {
        std::fs::create_dir_all(root.join(name).join("src")).unwrap();
        std::fs::write(root.join(name).join("Cargo.toml"), manifest(name, more)).unwrap();
        std::fs::write(root.join(name).join("src/lib.rs"), text).unwrap();
    }
    std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"base\", \"app\"]\nresolver = \"2\"\n").unwrap();
    let (part, app, app_manifest) = (root.join("base/src/part.rs"), root.join("app/src/lib.rs"), root.join("app/Cargo.toml"));
    std::fs::write(&part, "pub fn part() {}\n").unwrap();
    try_run_indexing(IndexOptions { path: root.clone(), builder: Some(IndexBuilder::Cargo), cache_dir: Some(cache.clone()), ..Default::default() }).expect("index");

    // The files named, how many there are, and the error.
    let told = |status: &Value| {
        let files = status["outdatedFiles"].as_array().unwrap_or_else(|| panic!("{status}"));
        let in_root = |file: &Value| file.as_str().unwrap().replace('\\', "/").rsplit_once("/w/").unwrap().1.to_string();
        (files.iter().map(in_root).collect::<Vec<_>>().join(" "), status["outdatedFileCount"].as_u64().unwrap(), status["error"].as_str().map(|error| error.replace('\\', "/")))
    };
    let mut server = Server::start(&root, &cache);
    let status = server.status_when(|status| !status["outdatedFiles"].is_null());
    assert_eq!(told(&status), (String::new(), 0, None));

    let older = ("base/src/part.rs".to_string(), 1, None);
    assert_eq!(told(&server.save(&part, "pub fn part( {}\n")), older);
    // Mended, and indexed by hand.
    let good = "pub fn part() {}\npub fn more() {}\n";
    std::fs::write(&part, good).unwrap();
    let by_hand = Command::new(env!("CARGO_BIN_EXE_ridx")).args(["index", "--builder", "cargo"]).arg(&root).env("RIDX_CACHE_DIR", &cache).output().unwrap();
    assert!(by_hand.status.success(), "{}", String::from_utf8_lossy(&by_hand.stderr));
    server.status_when(|status| status["outdatedFileCount"] == 0);
    assert_eq!(told(&server.save(&part, "pub fn part( {}\n")), older);
    // A crate with a wrong type is indexed as it is.
    assert_eq!(told(&server.save(&app, "pub fn app() -> bool {\n    base::base()\n}\n")), older);
    let status = server.save(&part, good);
    assert_eq!(told(&status), (String::new(), 0, None));

    let before = status["generation"].clone();
    server.write(&app_manifest, "[package\n");
    let status = server.status_when(|status| status["building"] == false && !status["error"].is_null());
    let error = told(&status).2.unwrap();
    assert!(error.contains("app/Cargo.toml:1:9"), "{error}");
    assert_eq!((&status["pendingChanges"], &status["generation"]), (&json!(true), &before));
    let status = server.save(&app_manifest, &manifest("app", "\n[dependencies]\nbase = { path = \"../base\" }\n"));
    assert_eq!((&status["pendingChanges"], told(&status)), (&json!(false), (String::new(), 0, None)));
}

/// The run of a server that was killed went on for minutes with nobody to take its index.
#[cfg(unix)]
#[test]
fn test_a_run_ends_with_a_server_that_is_killed() {
    if find_driver_binary().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (root, cache) = (dir.join("w"), dir.join("cache"));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"w\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
    std::fs::write(root.join("src/lib.rs"), "").unwrap();
    let script = "fn main() {\n    std::fs::write(\"started\", std::process::id().to_string()).unwrap();\n    std::thread::sleep(std::time::Duration::from_secs(300));\n}\n";
    std::fs::write(root.join("build.rs"), script).unwrap();

    let server = Server::start(&root, &cache);
    let began = Instant::now();
    let id = loop {
        match std::fs::read_to_string(root.join("started")).ok().filter(|id| !id.is_empty()) {
            Some(id) => break id,
            None => assert!(began.elapsed() < Duration::from_secs(120), "the build script does not start"),
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // One that ended is there until its parent looks at it.
    let script = format!("kill -0 {id} 2>/dev/null && case \"$(ps -o stat= -p {id} 2>/dev/null)\" in Z*) exit 1;; esac");
    let is_there = || Command::new("sh").args(["-c", &script]).status().unwrap().success();
    assert!(is_there());
    drop(server);
    let killed = Instant::now();
    while is_there() {
        assert!(killed.elapsed() < Duration::from_secs(20), "the build script goes on");
        std::thread::sleep(Duration::from_millis(20));
    }
}
