/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A package that was indexed, with files of it open in an editor.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub(super) struct Project {
    pub server: Server,
    pub src: PathBuf,
    dir: TestDir,
}

impl Project {
    /// The package `app` with the sources `files`. `None` where no driver was built.
    pub fn new(files: &[(&str, &str)]) -> Option<Self> {
        find_driver_binary()?;
        let dir = new_test_dir("ridx_open_project");
        let root = dir.0.canonicalize().unwrap().join("app");
        write(&root, "Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n");
        let src = root.join("src");
        files.iter().for_each(|(file, text)| write(&src, file, text));
        Self::index(&dir, &src);
        Some(Self { server: Server::start(&root), src, dir })
    }

    /// The same project by another path: the index and the client know it by a link. On Windows each project is one like that, with
    /// `C:\app` for its path and `\\?\C:\app` for the one without links.
    #[cfg(unix)]
    pub fn by_a_link(mut self) -> Self {
        let _ = self.server.send(json!({ "method": "shutdown" }));
        let (root, link) = (self.src.parent().unwrap().to_path_buf(), self.dir.0.join("link"));
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let mut dirs = vec![root.join("target/ridx")];
        while let Some(dir) = dirs.pop() {
            for path in fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()) {
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|extension| extension == "json") {
                    let text = fs::read_to_string(&path).unwrap();
                    fs::write(&path, text.replace(root.to_str().unwrap(), link.to_str().unwrap())).unwrap();
                }
            }
        }
        self.src = link.join("src");
        self.server = Server::start(&link);
        self
    }

    fn index(dir: &TestDir, src: &Path) {
        let driver = find_driver_binary().expect("driver");
        try_run_indexing(index_opts(src.parent().unwrap(), &dir.0.join("cas"), &driver)).expect("index");
    }

    /// Indexes what is on disk, for a new server without open files.
    pub fn index_again(&mut self) {
        let _ = self.server.send(json!({ "method": "shutdown" }));
        Self::index(&self.dir, &self.src);
        self.server = Server::start(self.src.parent().unwrap());
    }

    pub fn open(&mut self, file: &str, text: &str) -> String {
        self.server.open_with(&self.src.join(file), text)
    }

    /// The type hints of `file` with `text`: the line of each and its label, in their order.
    pub fn hints_with_lines(&mut self, file: &str, text: &str) -> Vec<(usize, String)> {
        let uri = self.open(file, text);
        let range = json!({ "start": { "line": 0, "character": 0 }, "end": { "line": text.lines().count(), "character": 0 } });
        let hints = self.server.send(json!({ "method": "textDocument/inlayHint", "params": { "textDocument": { "uri": uri }, "range": range } }));
        let hints = hints["result"].as_array().unwrap().iter().filter(|hint| hint["kind"] == 1);
        hints.map(|hint| (hint["position"]["line"].as_u64().unwrap() as usize, hint["label"].as_str().unwrap().trim_start_matches(": ").to_string())).collect()
    }

    pub fn hints(&mut self, file: &str, text: &str) -> Vec<String> {
        self.hints_with_lines(file, text).into_iter().map(|(_, label)| label).collect()
    }

    /// `name: type` for each line `let name = …` of `text`, by its hint. `name: ?` for one without.
    pub fn types(&mut self, file: &str, text: &str) -> Vec<String> {
        let hints = self.hints_with_lines(file, text);
        let declared = text.lines().enumerate().filter_map(|(line, code)| Some((line, code.trim().strip_prefix("let ")?.split(" = ").next()?)));
        let declared = declared.filter(|(_, name)| name.chars().all(|c| c.is_alphanumeric() || c == '_'));
        declared.map(|(line, name)| format!("{name}: {}", hints.iter().find(|(at, _)| *at == line).map_or("?", |(_, ty)| ty))).collect()
    }

    /// The fields and methods offered at `|` in `mark`, a part of `text`.
    pub fn members(&mut self, file: &str, text: &str, mark: &str) -> Vec<String> {
        let (uri, (line, character)) = (self.open(file, text), place(text, mark));
        let items = self.server.completion(&uri, line, character);
        // 2 is a method, 5 a field.
        items.iter().filter(|item| [2, 5].contains(&item["kind"].as_u64().unwrap_or(0))).map(|item| item["label"].as_str().unwrap().to_string()).collect()
    }

    /// The file and the text of the line that the definition of the name at `|` in `mark` is on, as `texts` or the disk have it.
    pub fn definition(&mut self, file: &str, text: &str, mark: &str, texts: &[(&str, &str)]) -> Option<String> {
        let (uri, (line, character)) = (self.open(file, text), place(text, mark));
        let found = self.server.definition(&uri, line, character);
        let found = found.as_array().and_then(|all| all.first()).cloned().unwrap_or(found);
        let (uri, range) = (found["uri"].as_str().or(found["targetUri"].as_str())?.to_string(), found.get("range").or(found.get("targetSelectionRange"))?.clone());
        let name = uri.rsplit('/').next()?.to_string();
        let open = texts.iter().find(|(file, _)| *file == name).map(|(_, text)| text.to_string());
        let text = open.or_else(|| std::fs::read_to_string(self.src.join(&name)).ok())?;
        Some(format!("{name}: {}", text.lines().nth(range["start"]["line"].as_u64()? as usize)?.trim()))
    }

    /// The answer to `request` at `|` in `mark`, a part of `text`.
    fn ask(&mut self, request: &str, file: &str, text: &str, mark: &str) -> Value {
        let (uri, (line, character)) = (self.open(file, text), place(text, mark));
        let place = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
        self.server.send(json!({ "method": format!("textDocument/{request}"), "params": place }))["result"].clone()
    }

    /// What hover shows at `|` in `mark`: the lines of its code, and whether documentation follows.
    pub fn hover_at(&mut self, file: &str, text: &str, mark: &str) -> (Vec<String>, bool) {
        let hover = self.ask("hover", file, text, mark);
        let shown = hover["contents"]["value"].as_str().unwrap_or_default();
        let (code, rest) = shown.split_once("\n---\n").unwrap_or((shown, ""));
        (code.lines().filter(|line| !line.is_empty() && !line.starts_with("```")).map(|line| line.trim().to_string()).collect(), !rest.is_empty())
    }

    /// What hover shows for the variable `name` where `file` declares it.
    pub fn hover(&mut self, file: &str, text: &str, name: &str) -> String {
        let (code, _) = self.hover_at(file, text, &format!("let |{name} ="));
        code.into_iter().find(|line| line.starts_with("let ")).unwrap_or_default()
    }

    /// The signature that is shown at `|` in `mark`.
    pub fn signature(&mut self, file: &str, text: &str, mark: &str) -> String {
        self.ask("signatureHelp", file, text, mark)["signatures"][0]["label"].as_str().unwrap_or_default().to_string()
    }
}
