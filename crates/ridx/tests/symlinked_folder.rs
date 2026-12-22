/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A project opened through a symbolic link: the answers name its files as the client did.
#![cfg(unix)]

use ridx::indexer::find_driver_binary;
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

const LIB: &str = "mod one;
use one::{Shape, Side};
pub fn total(s: &Side) -> u32 {
    s.area() + helper()
}
fn helper() -> u32 {
    1
}
";
const ONE: &str = "pub trait Shape {
    fn area(&self) -> u32;
}
pub struct Side(pub u32);
impl Shape for Side {
    fn area(&self) -> u32 {
        self.0
    }
}
";

/// Every file URI in `v`, among values and keys.
fn uris(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) if s.starts_with("file:") => out.push(s.clone()),
        Value::Array(a) => a.iter().for_each(|v| uris(v, out)),
        Value::Object(o) => o.iter().filter(|(k, _)| *k != "data").for_each(|(k, v)| {
            uris(&json!(k), out);
            uris(v, out);
        }),
        _ => {}
    }
}

#[test]
fn test_answers_keep_the_path_the_client_opened() {
    if find_driver_binary().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (real, link) = (dir.join("real"), dir.join("link"));
    std::fs::create_dir_all(real.join("src")).unwrap();
    std::fs::write(real.join("Cargo.toml"), "[package]\nname = \"w\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
    std::fs::write(real.join("src/lib.rs"), LIB).unwrap();
    std::fs::write(real.join("src/one.rs"), ONE).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut server = Server::start(&link, &dir.join("cache"));
    server.settled();
    let at = |file: &str| ridx::lsp::protocol::path_to_uri(link.join("src").join(file).to_str().unwrap());
    let (lib, one) = (at("lib.rs"), at("one.rs"));
    server.send(json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": lib, "languageId": "rust", "version": 1, "text": LIB } } }));
    let mut files = |method: &str, params: Value| {
        let answer = server.ask(method, params);
        let mut found = Vec::new();
        uris(&answer, &mut found);
        found.sort();
        found.dedup();
        (answer, found)
    };
    let place = |file: &str, line: u32, character: u32| json!({ "textDocument": { "uri": file }, "position": { "line": line, "character": character }, "context": { "includeDeclaration": true } });
    let (both, only_one, only_lib) = (vec![lib.clone(), one.clone()], vec![one.clone()], vec![lib.clone()]);

    assert_eq!(files("textDocument/definition", place(&lib, 0, 4)).1, only_one, "`mod one;`");
    assert_eq!(files("textDocument/definition", place(&lib, 2, 18)).1, only_one);
    assert_eq!(files("textDocument/implementation", place(&one, 0, 10)).1, only_one);
    assert_eq!(files("textDocument/references", place(&lib, 2, 18)).1, both);
    assert_eq!(files("workspace/symbol", json!({ "query": "Side" })).1, only_one);
    let mut renamed = place(&lib, 2, 18);
    renamed["newName"] = json!("Edge");
    assert_eq!(files("textDocument/rename", renamed).1, both);
    // An item of a hierarchy goes back to the server as the client got it.
    let (items, found) = files("textDocument/prepareCallHierarchy", place(&one, 5, 7));
    assert_eq!(found, only_one);
    assert_eq!(files("callHierarchy/incomingCalls", json!({ "item": items[0] })).1, only_lib);
    let (items, _) = files("textDocument/prepareCallHierarchy", place(&lib, 2, 7));
    assert_eq!(files("callHierarchy/outgoingCalls", json!({ "item": items[0] })).1, both);
    let (items, found) = files("textDocument/prepareTypeHierarchy", place(&one, 3, 11));
    assert_eq!(found, only_one);
    assert_eq!(files("typeHierarchy/supertypes", json!({ "item": items[0] })).1, only_one);

    // The edited buffer is the file the index knows, not another one at the link.
    let edited = LIB.replace("fn helper", "\n\nfn helper");
    server
        .send(json!({ "jsonrpc": "2.0", "method": "textDocument/didChange", "params": { "textDocument": { "uri": lib, "version": 2 }, "contentChanges": [{ "text": edited }] } }));
    let moved = server.ask("textDocument/definition", place(&lib, 3, 16));
    let moved = if moved.is_array() { moved[0].clone() } else { moved };
    assert_eq!((moved["uri"].as_str(), moved["range"]["start"]["line"].as_u64()), (Some(lib.as_str()), Some(7)), "{moved}");
}
