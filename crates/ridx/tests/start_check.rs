/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue #93: a server takes the index on disk as current only once it compared it with the files.

use ridx::indexer::{find_driver_binary, IndexBuilder, IndexOptions};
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
        let started = Instant::now();
        loop {
            let status = self.root_status();
            if status["pendingChanges"] == false && status["building"] == false {
                return status;
            }
            assert!(started.elapsed() < Duration::from_secs(120), "{status}");
            std::thread::sleep(Duration::from_millis(20));
        }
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
    ridx::indexer::try_run_indexing(options).expect("index");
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
