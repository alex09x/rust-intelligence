/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Issue #106: an item may have the name of a crate, its own (`mod config` in the crate `config`) or one its crate uses
//! (`mod config` in an `app` that depends on `config`). Two workspaces that differ only in the name of those items have
//! to get the same answers, for the saved text and for one typed since.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use protobuf::Message;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The sources, `ITEM` standing for the name in question.
const FILES: [(&str, &str); 5] = [
    (
        "config/src/lib.rs",
        r#"//! Settings, see [`ITEM::load`] and [`load`].
pub mod ITEM;
pub use crate::ITEM::Config as Settings;

#[macro_export]
macro_rules! ITEM {
    ($size:expr) => {
        $crate::ITEM::Config::new($size)
    };
}

/// The settings of the root.
pub struct Config {
    pub depth: u32,
}

/// Loads from the root.
pub fn load() -> Config {
    Config { depth: ITEM(1) }
}

/// One more.
pub fn ITEM(depth: u32) -> u32 {
    depth + 1
}
"#,
    ),
    (
        "config/src/ITEM.rs",
        r#"//! The module.
pub mod parts;

/// The settings of the module.
#[derive(Clone)]
pub struct Config {
    pub size: u32,
}

impl Config {
    pub fn new(size: u32) -> Self {
        Config { size }
    }

    pub fn grow(&mut self, by: u32) -> u32 {
        self.size += by;
        self.size
    }
}

/// Loads from the module.
pub fn load() -> Config {
    let mut read = Config::new(2);
    read.grow(parts::all().len() as u32);
    read
}
"#,
    ),
    ("config/src/ITEM/parts.rs", "pub fn all() -> Vec<super::Config> {\n    vec![crate::ITEM::Config::new(1)]\n}\n"),
    (
        "app/src/lib.rs",
        r#"mod ITEM;

use ::config::load as read;
use ::config::Settings;

pub fn run() -> u32 {
    let own = ITEM::load();
    let root = ::config::load();
    let module = ::config::ITEM::load();
    let mut made: Settings = ::config::ITEM!(1);
    own.width + root.depth + module.size + made.grow(1) + read().depth
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs() {
        assert_eq!(run(), ITEM::load().width + ::config::ITEM(20));
    }
}
"#,
    ),
    (
        "app/src/ITEM.rs",
        r#"//! The program's own module.

/// The settings of the program.
pub struct Config {
    pub width: u32,
}

/// Loads for the program.
pub fn load() -> Config {
    Config { width: ::config::ITEM::load().size }
}
"#,
    ),
];

/// What the unsaved text of a file has at its end; every unsaved text also has a new line on top.
const TYPED: [(&str, &str); 2] = [
    (
        "app/src/lib.rs",
        r#"
pub fn typed(kept: &mut Settings) -> u32 {
    let own = ITEM::load();
    kept.shrink();
    own.width + ::config::ITEM::load().size + ::config::load().depth
}
"#,
    ),
    (
        "config/src/ITEM.rs",
        r#"
pub struct Typed(pub Config);

pub fn typed() -> Typed {
    Typed(super::ITEM::load())
}

impl Config {
    pub fn shrink(&mut self) {
        self.size -= 1;
    }
}
"#,
    ),
];

const ASKED: [&str; 8] = ["definition", "typeDefinition", "references", "documentHighlight", "hover", "prepareRename", "rename", "signatureHelp"];

/// A workspace whose items in question are called `item`, indexed and open in a server.
struct Project {
    root: PathBuf,
    index: PathBuf,
    item: &'static str,
    server: Server,
}

impl Project {
    fn new(root: PathBuf, item: &'static str, driver: &std::path::Path) -> Self {
        write(&root, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"config\"]\nresolver = \"2\"\n");
        for (name, dependency) in [("config", ""), ("app", "config = { path = \"../config\" }\n")] {
            write(&root, &format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependency}"));
        }
        for (file, text) in FILES {
            write(&root, &file.replace("ITEM", item), &text.replace("ITEM", item));
        }
        let index = try_run_indexing(index_opts(&root, &root.with_extension("cas"), driver)).expect("index").variant_out_dir;
        Project { server: Server::start(&root), root, index, item }
    }

    /// The text of `file`, saved or typed.
    fn text(&self, file: &str, unsaved: bool) -> String {
        let of = |files: &[(&str, &str)]| files.iter().find(|(name, _)| *name == file).map_or(String::new(), |(_, text)| text.replace("ITEM", self.item));
        if unsaved {
            format!("// A new line on top.\n{}{}", of(&FILES), of(&TYPED))
        } else {
            of(&FILES)
        }
    }

    fn open(&mut self, file: &str, unsaved: bool) -> String {
        let text = self.text(file, unsaved);
        self.server.open_with(&self.root.join(file.replace("ITEM", self.item)), &text)
    }

    fn ask(&mut self, method: &str, uri: &str, (line, character): (usize, usize)) -> Value {
        let mut params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
        match method {
            "references" => params["context"] = json!({ "includeDeclaration": true }),
            "rename" => params["newName"] = json!("renamed"),
            _ => {}
        }
        let answer = self.server.send(json!({ "method": format!("textDocument/{method}"), "params": params }));
        let answer = if answer["error"].is_null() { &answer["result"] } else { &answer["error"]["message"] };
        self.tidy(answer)
    }

    /// An answer in the words both workspaces share: no root folder, `config` for the item, lists in one order. A path
    /// may be written in full in one of them: `config::config::load` and `app::config::load` are `config::load` here.
    fn tidy(&self, answer: &Value) -> Value {
        let words = |s: &str| {
            let uri = path_to_uri(self.root.to_str().unwrap());
            let s = s.replace(&uri, "").replace(&uri_to_path(&uri), "").replace(self.root.to_str().unwrap(), "");
            s.replace(self.item, "config").replace("config::config", "config").replace("app::config", "config")
        };
        match answer {
            Value::String(s) => Value::String(words(s)),
            Value::Array(all) => {
                let mut all: Vec<Value> = all.iter().map(|v| self.tidy(v)).collect();
                all.sort_by_key(Value::to_string);
                Value::Array(all)
            }
            Value::Object(fields) => Value::Object(fields.iter().filter(|(k, _)| !matches!(k.as_str(), "data" | "sortText")).map(|(k, v)| (words(k), self.tidy(v))).collect()),
            other => other.clone(),
        }
    }

    /// The answers at every name of every file, by request and place.
    fn answers(&mut self, unsaved: bool) -> BTreeMap<String, Value> {
        let files = FILES.map(|(file, _)| (file, self.open(file, unsaved)));
        let mut all = BTreeMap::new();
        for (file, uri) in &files {
            for (line, text) in self.text(file, unsaved).lines().enumerate() {
                for (at, after_a_dot) in names(text) {
                    let place = format!("{file}:{}:{}: {}", line + 1, at + 1, text.trim().replace(self.item, "config"));
                    for method in ASKED {
                        all.insert(format!("{place} {method}"), self.ask(method, uri, (line, at)));
                    }
                    if after_a_dot {
                        all.insert(format!("{place} completion"), self.ask("completion", uri, (line, at)));
                    }
                }
            }
        }
        all
    }

    /// What `ridx scip` writes: the symbols at every place of every file, and what it says of each.
    fn exported(&self) -> BTreeMap<String, Value> {
        let output = self.root.join("index.scip");
        let ws = ridx_format::WorkspaceIndex::open(&self.index).expect("open");
        crate::scip_export::export(&ws, &self.root, &output).expect("export");
        let index = scip::types::Index::parse_from_bytes(&std::fs::read(&output).unwrap()).unwrap();
        let mut all = BTreeMap::new();
        let mut add = |at: String, said: Value| all.entry(self.tidy(&json!(at)).as_str().unwrap().to_string()).or_insert_with(Vec::new).push(self.tidy(&said));
        for document in &index.documents {
            for o in &document.occurrences {
                add(format!("{} {:?}", document.relative_path, o.range), json!([o.symbol, o.symbol_roles, o.enclosing_range]));
            }
        }
        for symbol in index.documents.iter().flat_map(|d| &d.symbols).chain(&index.external_symbols) {
            let related: Vec<Value> = symbol.relationships.iter().map(|r| json!([r.symbol, r.is_implementation, r.is_reference])).collect();
            add(symbol.symbol.clone(), json!([symbol.display_name, format!("{:?}", symbol.kind), related]));
        }
        all.into_iter().map(|(at, said)| (at, self.tidy(&Value::Array(said)))).collect()
    }
}

/// Fails with the first answers that are not the same in both workspaces.
fn assert_same(what: &str, a: BTreeMap<String, Value>, b: BTreeMap<String, Value>) {
    assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>(), "{what}");
    let differ = a.iter().filter(|(place, answer)| b[*place] != **answer);
    let differ: Vec<_> = differ.map(|(place, answer)| format!("{place}\n  same:  {}\n  other: {}", only_in(answer, &b[place]), only_in(&b[place], answer))).collect();
    assert!(differ.is_empty(), "{what}: {} of {} differ:\n{}", differ.len(), a.len(), differ[..differ.len().min(12)].join("\n"));
}

/// Where the names of a line start, and whether a `.` or a `::` stands before them.
fn names(line: &str) -> Vec<(usize, bool)> {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let starts = line.char_indices().filter(|&(i, c)| is_word(c) && !c.is_ascii_digit() && !line[..i].ends_with(is_word));
    starts.map(|(i, _)| (i, line[..i].ends_with('.') || line[..i].ends_with("::"))).collect()
}

/// What the answer `a` has and `b` has not: the elements of a list, or of the items of a completion, else all of it.
fn only_in(a: &Value, b: &Value) -> Value {
    let list = |v: &Value| v.as_array().or(v["items"].as_array()).cloned();
    match (list(a), list(b)) {
        (Some(a), Some(b)) => Value::Array(a.into_iter().filter(|v| !b.contains(v)).collect()),
        _ => a.clone(),
    }
}

/// The place of `|` in `line`, which stands in `text` without it.
fn place(text: &str, line: &str) -> (usize, usize) {
    let at = text.find(&line.replace('|', "")).unwrap_or_else(|| panic!("no `{line}`")) + line.find('|').unwrap();
    let before = &text[..at];
    (before.matches('\n').count(), before.len() - before.rfind('\n').map_or(0, |i| i + 1))
}

#[test]
fn an_item_named_like_a_crate_is_answered_like_any_other() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_crate_and_module");
    let root = dir.0.canonicalize().unwrap();
    let (mut same, mut other) = (Project::new(root.join("same"), "config", &driver), Project::new(root.join("other"), "konfig", &driver));
    assert_same("the SCIP file", same.exported(), other.exported());
    for unsaved in [false, true] {
        assert_same(if unsaved { "unsaved text" } else { "saved text" }, same.answers(unsaved), other.answers(unsaved));
    }
    the_right_one_is_meant(&mut same);
}

/// The answers themselves, where one of the items could stand for another. Both workspaces give the same ones.
fn the_right_one_is_meant(project: &mut Project) {
    let files = ["/config/src/lib.rs", "/config/src/config.rs", "/config/src/config/parts.rs", "/app/src/lib.rs", "/app/src/config.rs"];
    let [root, module, _, app, own] = files;
    for unsaved in [false, true] {
        let uris = FILES.map(|(file, _)| project.open(file, unsaved));
        let texts: BTreeMap<_, _> = files.into_iter().zip(FILES.map(|(file, _)| project.text(file, unsaved))).collect();
        let mut at = |method: &str, line: &str| project.ask(method, &uris[3], place(&texts[app], &line.replace("ITEM", "config")));
        // The file of a location, and where in it the location starts.
        let start = |location: &Value| {
            let start = &location["range"]["start"];
            (location["uri"].as_str().unwrap_or_default().to_string(), (start["line"].as_u64().unwrap_or(9999) as usize, start["character"].as_u64().unwrap_or(9999) as usize))
        };

        let definitions = [
            ("own = ITEM::|load()", own, "pub fn |load()"),
            ("own = |ITEM::load()", own, "|"),
            ("root = ::config::|load()", root, "pub fn |load()"),
            ("module = ::config::ITEM::|load()", module, "pub fn |load()"),
            ("module = ::config::|ITEM::load()", module, "|"),
            ("module = ::|config::ITEM::load()", root, "|"),
            ("::config::|ITEM!(1)", root, "macro_rules! |config"),
            ("::config::|ITEM(20)", root, "pub fn |config("),
        ];
        let typed = [("kept.|shrink()", module, "pub fn |shrink(")];
        for (line, file, declared) in definitions.into_iter().chain(typed.into_iter().filter(|_| unsaved)) {
            let answer = at("definition", line);
            assert_eq!(start(if answer.is_array() { &answer[0] } else { &answer }), (file.to_string(), place(&texts[file], declared)), "unsaved: {unsaved}, {line}");
        }

        // Three functions are called `load`, and each has its own uses, also in what is typed.
        let typed = "own.width + ::config::config::load().size + ::config::load().depth";
        for (line, mut expected, typed) in [
            (
                "own = ITEM::|load()",
                vec!["let own = config::load();", "assert_eq!(run(), config::load().width + ::config::config(20));", "pub fn load() -> Config {"],
                vec!["let own = config::load();"],
            ),
            (
                "root = ::config::|load()",
                vec![
                    "use ::config::load as read;",
                    "let root = ::config::load();",
                    "own.width + root.depth + module.size + made.grow(1) + read().depth",
                    "pub fn load() -> Config {",
                ],
                vec![typed],
            ),
            (
                "module = ::config::ITEM::|load()",
                vec!["let module = ::config::config::load();", "Config { width: ::config::config::load().size }", "pub fn load() -> Config {"],
                vec![typed, "Typed(super::config::load())"],
            ),
        ] {
            expected.extend(typed.into_iter().filter(|_| unsaved));
            expected.sort_unstable();
            let answer = at("references", line);
            let used = |location: &Value| {
                let (file, (line, _)) = start(location);
                texts[file.as_str()].lines().nth(line).unwrap().trim()
            };
            let mut found: Vec<&str> = answer.as_array().unwrap().iter().map(used).collect();
            found.sort_unstable();
            assert_eq!(found, expected, "unsaved: {unsaved}, {line}");
        }

        let refused = "Cannot rename crate 'config': its name comes from Cargo.toml";
        assert_eq!(at("rename", "module = ::|config::ITEM::load()"), refused);
        assert_eq!(at("prepareRename", "root = ::|config::load()"), refused);

        for (line, has, has_not) in [("own.|width", "width", ["size", "depth"]), ("root.|depth", "depth", ["size", "width"]), ("module.|size", "size", ["width", "depth"])] {
            let items = at("completion", line);
            let labels: Vec<&str> = items["items"].as_array().or(items.as_array()).unwrap().iter().filter_map(|i| i["label"].as_str()).collect();
            assert!(labels.contains(&has) && !has_not.iter().any(|name| labels.contains(name)), "unsaved: {unsaved}, {line}: {labels:?}");
        }
    }
}
