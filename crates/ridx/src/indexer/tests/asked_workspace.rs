/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A workspace with an index and a server on it, for tests that ask about places in its texts and change these.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) struct Workspace {
    pub(super) server: Server,
    pub(super) root: PathBuf,
    /// The texts on disk.
    pub(super) texts: BTreeMap<String, String>,
    cas: PathBuf,
    driver: PathBuf,
    _dir: TestDir,
}

/// The manifest of the package `name`, with `rest` below.
pub(super) fn package(name: &str, rest: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}")
}

impl Workspace {
    /// `None` without the driver.
    pub(super) fn new(name: &str, texts: BTreeMap<String, String>) -> Option<Self> {
        let driver = find_driver_binary()?;
        let dir = new_test_dir(name);
        let root = dir.0.canonicalize().unwrap().join("ws");
        texts.iter().for_each(|(file, text)| write(&root, file, text));
        let cas = dir.0.join("cas");
        try_run_indexing(index_opts(&root, &cas, &driver)).expect("index");
        Some(Self { server: Server::start(&root), root, texts, cas, driver, _dir: dir })
    }

    /// Makes the index anew, and starts another server.
    pub(super) fn index(&mut self) {
        try_run_indexing(index_opts(&self.root, &self.cas, &self.driver)).expect("index");
        self.server = Server::start(&self.root);
    }

    /// Writes `file`, and waits until the server looks at the files again.
    pub(super) fn write(&mut self, file: &str, text: &str) {
        write(&self.root, file, text);
        self.texts.insert(file.to_string(), text.to_string());
        std::thread::sleep(std::time::Duration::from_millis(1100));
    }

    pub(super) fn uri(&self, file: &str) -> String {
        path_to_uri(self.root.join(file).to_str().unwrap())
    }

    /// The answer to `method` at `|` in `mark`, a part of `file`.
    pub(super) fn ask(&mut self, method: &str, file: &str, mark: &str) -> Value {
        let (line, character) = place(&self.texts[file], mark);
        let params = json!({ "textDocument": { "uri": self.uri(file) }, "position": { "line": line, "character": character } });
        self.server.send(json!({ "method": format!("textDocument/{method}"), "params": params }))["result"].clone()
    }

    /// The places of an answer, sorted: `file:line:column`, from 1. One that is there twice is twice in it.
    pub(super) fn places(&self, answer: &Value) -> Vec<String> {
        let one = |place: &Value| {
            let file = ridx_format::canonicalize_best_effort(Path::new(&uri_to_path(place["uri"].as_str().unwrap())));
            let file = file.strip_prefix(ridx_format::canonicalize_best_effort(&self.root)).unwrap().display().to_string().replace('\\', "/");
            let number = |key: &str| place["range"]["start"][key].as_u64().unwrap() + 1;
            format!("{file}:{}:{}", number("line"), number("character"))
        };
        let list = answer.as_array().cloned().unwrap_or_else(|| if answer.is_null() { vec![] } else { vec![answer.clone()] });
        let mut found: Vec<String> = list.iter().map(one).collect();
        found.sort();
        found
    }

    pub(super) fn at(&mut self, method: &str, file: &str, mark: &str) -> Vec<String> {
        let answer = self.ask(method, file, mark);
        self.places(&answer)
    }

    /// The names of the functions that call the one at `mark`.
    pub(super) fn callers(&mut self, file: &str, mark: &str) -> Vec<String> {
        let item = self.ask("prepareCallHierarchy", file, mark)[0].clone();
        let calls = self.server.send(json!({ "method": "callHierarchy/incomingCalls", "params": { "item": item } }))["result"].clone();
        let mut names: Vec<String> = calls.as_array().into_iter().flatten().map(|call| call["from"]["name"].as_str().unwrap().to_string()).collect();
        names.sort();
        names
    }

    /// Where the functions are that the one at `mark` calls.
    pub(super) fn called(&mut self, file: &str, mark: &str) -> Vec<String> {
        let item = self.ask("prepareCallHierarchy", file, mark)[0].clone();
        let calls = self.server.send(json!({ "method": "callHierarchy/outgoingCalls", "params": { "item": item } }))["result"].clone();
        let of = |call: &Value| json!({ "uri": call["to"]["uri"], "range": call["to"]["selectionRange"] });
        let called = calls.as_array().into_iter().flatten().map(of).collect::<Vec<_>>();
        self.places(&called.into())
    }

    pub(super) fn symbols(&mut self, query: &str) -> Vec<String> {
        let found = self.server.send(json!({ "method": "workspace/symbol", "params": { "query": query } }))["result"].clone();
        let of = |symbol: &Value| symbol["location"].clone();
        let named = found.as_array().into_iter().flatten().filter(|symbol| symbol["name"] == query).map(of).collect::<Vec<_>>();
        self.places(&named.into())
    }
}
