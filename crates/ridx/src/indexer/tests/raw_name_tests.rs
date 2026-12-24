/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A crate of edition 2024 has to write `r#gen` where one of edition 2021 writes `gen`, and `r#type` is written so in
//! every edition (issue #108). The same source is written with the name and with its raw form, and every answer about
//! every use of it has to be the same but for the `r#`.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::protocol::uri_to_path;
use ridx_format::raw_names;
use serde_json::{json, Value};

/// The items: `§` stands for their name, `¤` for the name as a link in a doc comment has it, without `r#`.
const OLD: &str = include_str!("raw_names/old.txt");
/// Their uses; behind the line `//--typed--` what is typed after the index was made. `¦` is a place to ask about too.
const USER: &str = include_str!("raw_names/user.txt");

/// What is asked at each use of the name.
const POINT: [&str; 16] = [
    "definition",
    "declaration",
    "typeDefinition",
    "implementation",
    "references",
    "documentHighlight",
    "hover",
    "prepareRename",
    "rename",
    "prepareCallHierarchy",
    "signatureHelp",
    "completion",
    "codeAction",
    "linkedEditingRange",
    "moniker",
    "selectionRange",
];
/// What is asked for the whole file.
const WHOLE: [&str; 5] = ["documentSymbol", "inlayHint", "foldingRange", "codeLens", "documentLink"];

/// A crate that uses the items of the crate `old`.
struct User {
    krate: &'static str,
    old: &'static str,
    name: &'static str,
    edition: &'static str,
}

impl User {
    /// The crates that write the name as it is and with `r#`, each name with the edition of its crate.
    fn pair([plain, raw]: [(&'static str, &'static str); 2]) -> [User; 2] {
        // The items of `r#gen` are those that the crate of edition 2021 calls `gen`.
        let old = if raw_names::of_token(raw.0) == plain.0 { "old_a" } else { "old_b" };
        [User { krate: "user_a", old: "old_a", name: plain.0, edition: plain.1 }, User { krate: "user_b", old, name: raw.0, edition: raw.1 }]
    }

    fn spell(&self, template: &str) -> String {
        template.replace("old::", &format!("{}::", self.old)).replace('§', self.name).replace('¤', self.name.trim_start_matches("r#")).replace('¦', "")
    }

    /// `text` with the name told by `§`, however it is written, and the crates by what they are to this one.
    fn told(&self, text: &str) -> String {
        let text = text.replace(self.krate, "OWN").replace("user_a", "OTHER").replace("user_b", "OTHER").replace("old_a", "OLD").replace("old_b", "OLD");
        let bare = self.name.trim_start_matches("r#");
        // The name of a new type alias for the function, `TypoFn`, of a constant made from the variable, `TYPO`, and of a variable
        // where that one is taken, `typo1`.
        let made = [(format!("{}{}Fn", bare[..1].to_uppercase(), &bare[1..]), "§Fn"), (bare.to_uppercase(), "§CONST"), (format!("{bare}1"), "§1")];
        let is_keyword = raw_names::printed(bare, || 2015) != bare;
        let (mut out, mut copied) = (String::new(), 0);
        for token in raw_names::tokens(&text) {
            // Without its `r#` a keyword is the name in the path of a doc link only.
            let in_path = || text[..token.start].ends_with("::") || text[token.end..].starts_with("::");
            let is_name = text[token.clone()] == *self.name || (text[token.clone()] == *bare && (!is_keyword || in_path()));
            let of_name = made.iter().find(|(made, _)| *made == text[token.clone()]).map(|(_, told)| *told);
            if let Some(told) = of_name.or(is_name.then_some("§")) {
                out.push_str(&text[copied..token.start]);
                out.push_str(told);
                copied = token.end;
            }
        }
        out + &text[copied..]
    }
}

/// `column` of `line` as if every raw name before it was written without its `r#`.
fn plain_column(line: &str, column: u64) -> u64 {
    column - line.match_indices("r#").map(|(at, _)| column.saturating_sub(at as u64).min(2)).sum::<u64>()
}

/// What the server answers for one crate.
struct Side<'a> {
    server: &'a mut Server,
    user: &'a User,
    text: String,
    uri: String,
}

impl Side<'_> {
    fn ask(&mut self, method: &str, params: Value) -> Value {
        let answer = self.server.send(json!({ "method": method, "params": params }));
        answer.get("error").map_or_else(|| answer["result"].clone(), |error| json!({ "error": error["message"] }))
    }

    /// The answer to `method` at a place, with the calls of an item that a call hierarchy starts from.
    fn at(&mut self, method: &str, line: usize, column: usize) -> Value {
        let at = json!({ "line": line, "character": column });
        let document = json!({ "uri": self.uri });
        let params = match method {
            "references" => json!({ "textDocument": document, "position": at, "context": { "includeDeclaration": true } }),
            "rename" => json!({ "textDocument": document, "position": at, "newName": "renamed" }),
            "selectionRange" => json!({ "textDocument": document, "positions": [at] }),
            "codeAction" => json!({ "textDocument": &document, "range": { "start": at, "end": at }, "context": { "diagnostics": [] } }),
            _ => json!({ "textDocument": document, "position": at }),
        };
        let mut answer = self.ask(&format!("textDocument/{method}"), params);
        if method == "codeAction" {
            // Some actions are for a selected expression, and some are worked out when they are chosen.
            let code = self.text.lines().nth(line).unwrap_or_default().trim_end();
            let range =
                json!({ "start": { "line": line, "character": code.len() - code.trim_start().len() }, "end": { "line": line, "character": code.trim_end_matches(';').len() } });
            let selected = self.ask("textDocument/codeAction", json!({ "textDocument": document, "range": range, "context": { "diagnostics": [] } }));
            answer = json!([answer, selected]);
            for action in answer.as_array_mut().unwrap().iter_mut().flat_map(|answer| answer.as_array_mut().into_iter().flatten()) {
                if action["edit"].is_null() && action["command"].is_null() {
                    *action = self.ask("codeAction/resolve", action.take());
                }
            }
        }
        self.check_written(method, &answer);
        match method {
            "completion" => return self.accepted(&answer, line, column),
            "prepareCallHierarchy" => {}
            _ => return answer,
        }
        let items = answer.as_array().cloned().unwrap_or_default();
        let mut calls = Vec::new();
        for item in &items {
            for (calls_of, end) in [("callHierarchy/incomingCalls", "from"), ("callHierarchy/outgoingCalls", "to")] {
                for mut call in self.ask(calls_of, json!({ "item": item })).as_array().cloned().unwrap_or_default() {
                    // The ranges are in the file of the caller.
                    call["fromRanges"] = json!({ "uri": if end == "from" { &call["from"]["uri"] } else { &item["uri"] }, "ranges": call["fromRanges"] });
                    calls.push(call);
                }
            }
        }
        json!([items, calls])
    }

    /// The semantic tokens, each with its columns, its type and its modifiers.
    fn colors(&mut self) -> Vec<(String, Value)> {
        let answer = self.ask("textDocument/semanticTokens/full", json!({ "textDocument": { "uri": self.uri } }));
        let data: Vec<u64> = answer["data"].as_array().unwrap().iter().filter_map(Value::as_u64).collect();
        let (mut line, mut column) = (0, 0);
        let tokens = data.chunks(5).map(|token| {
            (line, column) = if token[0] > 0 { (line + token[0], token[1]) } else { (line, column + token[1]) };
            let text = self.text.lines().nth(line as usize).unwrap_or_default();
            let columns = [column, column + token[2]].map(|column| plain_column(text, column));
            (format!("semanticTokens {}: {}", line + 1, self.user.told(text)), json!([columns, token[3], token[4]]))
        });
        tokens.collect()
    }

    /// The items of a completion list that have to do with the name, each with the line that accepting it makes.
    fn accepted(&self, list: &Value, line: usize, column: usize) -> Value {
        let text = self.text.lines().nth(line).unwrap_or_default();
        let is_name = |c: char| c.is_alphanumeric() || c == '_';
        let word = text[..column].trim_end_matches(is_name).len()..text.len() - text[column..].trim_start_matches(is_name).len();
        let accepted = list["items"].as_array().into_iter().flatten().filter_map(|item| {
            // The list shows a name without its `r#`: `type(as Rng)`. The keywords and what is written behind a value
            // (`return expr`) are no names, and none of them begins with a `r#`.
            let label = item["label"].as_str().unwrap();
            let (name, rest) = label.split_at(label.find(|c| !is_name(c)).unwrap_or(label.len()));
            let is_word = matches!(item["kind"].as_u64(), Some(14 | 15));
            let is_it = !is_word && raw_names::is_token_of(self.user.name, name);
            if (is_word && word.start < column) || !(is_it || self.user.told(&item.to_string()).contains('§')) {
                return None;
            }
            let label = if is_it { format!("§{rest}") } else { label.to_string() };
            let edit = &item["textEdit"];
            let end = |end: &str| edit["range"][end]["character"].as_u64().map(|column| column as usize);
            let range = end("start").unwrap_or(word.start)..end("end").unwrap_or(word.end);
            let new = [&edit["newText"], &item["insertText"], &item["label"]].into_iter().find_map(Value::as_str).unwrap();
            let line = format!("{}{new}{}", &text[..range.start], &text[range.end..]);
            Some(json!({ "label": label, "kind": item["kind"], "detail": item["detail"], "line": line, "more": item["additionalTextEdits"] }))
        });
        accepted.collect::<Vec<_>>().into()
    }

    /// `answer` with its places and names told as [`User::told`] has them; `uri` is the file its ranges are in.
    fn told(&self, answer: &Value, uri: &str) -> Value {
        match answer {
            Value::Object(fields) => {
                let uri = ["uri", "targetUri"].iter().find_map(|key| fields.get(*key)?.as_str()).or_else(|| fields.get("textDocument")?["uri"].as_str()).unwrap_or(uri);
                if let (Some(line), Some(column), 2) = (fields.get("line").and_then(Value::as_u64), fields.get("character").and_then(Value::as_u64), fields.len()) {
                    let disk;
                    let text = if uri == self.uri {
                        &self.text
                    } else {
                        disk = fs::read_to_string(uri_to_path(uri)).unwrap_or_default();
                        &disk
                    };
                    return json!([line, plain_column(text.lines().nth(line as usize).unwrap_or_default(), column)]);
                }
                let own = |key: &str| if key == "originSelectionRange" { self.uri.as_str() } else { uri };
                // Folding ranges have their columns in fields of the range itself, and changes are listed by file.
                let fold = |key: &str, value: &Value| {
                    let line = fields.get(&format!("{}Line", key.strip_suffix("Character")?))?.as_u64()?;
                    Some(json!(plain_column(self.text.lines().nth(line as usize)?, value.as_u64()?)))
                };
                let in_file = |key: &str| if key.starts_with("file:") { key.to_string() } else { own(key).to_string() };
                // The edits of a document that was changed are listed twice.
                let is_told = |key: &str| key != "content_hash" && (key != "changes" || !fields.contains_key("documentChanges"));
                let told = fields.iter().filter(|(key, _)| is_told(key));
                let told = told.map(|(key, value)| (self.user.told(key), fold(key, value).unwrap_or_else(|| self.told(value, &in_file(key)))));
                told.collect::<serde_json::Map<_, _>>().into()
            }
            Value::Array(items) => {
                let mut items: Vec<Value> = items.iter().map(|item| self.told(item, uri)).collect();
                // Which of the two crates comes first is no difference.
                if items.iter().all(Value::is_object) {
                    items.sort_by_key(Value::to_string);
                }
                items.into()
            }
            Value::String(text) => self.user.told(text).into(),
            other => other.clone(),
        }
    }

    /// Every answer about the crate's file with the text `template`, with the request and the place it is for.
    fn answers(&mut self, template: &str) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        for method in WHOLE {
            let end = json!({ "line": template.lines().count(), "character": 0 });
            let params = json!({ "textDocument": { "uri": self.uri }, "range": { "start": { "line": 0, "character": 0 }, "end": end } });
            let answer = self.ask(&format!("textDocument/{method}"), params);
            out.push((method.to_string(), self.told(&answer, &self.uri)));
        }
        out.extend(self.colors());
        let acts = template.lines().position(|line| line == "pub mod acts {").unwrap();
        let acts = acts..acts + template.lines().skip(acts).position(|line| line == "}").unwrap();
        for (line, source) in template.lines().enumerate() {
            // Each use of the name, with the width of its `r#`, and what it leads to: the `make` of `old::§::make`.
            let mut places = Vec::new();
            for (at, mark) in source.match_indices(['§', '¤', '¦']) {
                places.push((at, if mark == "§" { self.user.name.rfind('#').map_or(0, |at| at + 1) } else { 0 }));
                let behind = &source[at + mark.len()..];
                if behind.strip_prefix("::").is_some_and(|member| member.starts_with(char::is_alphabetic)) {
                    places.push((source.len() - behind.len() + "::".len(), 0));
                }
            }
            for (number, (at, raw)) in places.into_iter().enumerate() {
                let start = self.user.spell(&source[..at]).len();
                // What code actions change is no other place to complete a name.
                for method in POINT.into_iter().filter(|method| *method != "completion" || !acts.contains(&line)) {
                    // A name is completed in front of it and behind its first letter, in turn.
                    let column = if method == "completion" && (line + number) % 2 == 0 { start + raw + 1 } else { start };
                    let answer = self.at(method, line, column);
                    let asked = format!("{method} {}:{}| {source}", line + 1, plain_column(&self.user.spell(source), column as u64));
                    out.push((asked, self.told(&answer, &self.uri)));
                }
            }
        }
        out
    }

    /// In a crate of edition 2024 no answer writes a `gen` without its `r#`.
    fn check_written(&self, method: &str, answer: &Value) {
        match answer {
            Value::Array(items) => items.iter().for_each(|item| self.check_written(method, item)),
            Value::Object(fields) => {
                for (key, value) in fields {
                    match value {
                        Value::String(text) if self.user.edition == "2024" && matches!(key.as_str(), "newText" | "insertText") => {
                            let mut code = text.lines().filter(|line| !line.trim_start().starts_with("//"));
                            let is_bare = code.any(|line| raw_names::tokens(line).any(|token| line[token] == *"gen"));
                            assert!(!is_bare, "{method} writes {text:?}");
                        }
                        // The edits of the crate of edition 2021 are in the answer to a rename too.
                        _ if fields.get("textDocument").is_some_and(|document| document["uri"] != self.uri) => {}
                        _ => self.check_written(method, value),
                    }
                }
            }
            _ => {}
        }
    }
}

/// Asks both crates about every use of their name, as saved and with the text that is typed later.
fn compare(names: [(&'static str, &'static str); 2]) {
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_raw_names");
    // Answers name a file by its real path, which the temporary directory of a Mac is not.
    let root = fs::canonicalize(&dir.0).unwrap();
    let (saved, typed) = USER.split_once("//--typed--\n").unwrap();
    let users = User::pair(names);
    // Crates that use the same items are in one workspace.
    let workspace = |user: &User| root.join(if users[0].old == users[1].old { "both" } else { user.krate });
    for user in &users {
        let package = |name: &str, edition: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n");
        let (ws, old, krate) = (workspace(user), user.old, user.krate);
        write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"old_*\", \"user_*\"]\nresolver = \"2\"\n");
        write(&ws, &format!("{krate}/Cargo.toml"), &format!("{}\n[dependencies]\n{old} = {{ path = \"../{old}\" }}\n", package(krate, user.edition)));
        write(&ws, &format!("{krate}/src/lib.rs"), &user.spell(saved));
        if user.edition == "2021" {
            write(&ws, &format!("{old}/Cargo.toml"), &package(old, "2021"));
            write(&ws, &format!("{old}/src/lib.rs"), &user.spell(OLD));
        }
    }
    let lock = lock_indexer_test();
    let mut workspaces = users.each_ref().map(workspace).to_vec();
    workspaces.dedup();
    for ws in &workspaces {
        try_run_indexing(index_opts(ws, &root.join("cas"), &driver)).expect("index");
    }
    drop(lock);

    let answers = |user: &User, template: &str| {
        let ws = workspace(user);
        let (mut server, file) = (Server::start(&ws), ws.join(user.krate).join("src/lib.rs"));
        let text = user.spell(template);
        let uri = server.open(&file);
        if text != fs::read_to_string(&file).unwrap() {
            let change = json!({ "textDocument": { "uri": uri, "version": 2 }, "contentChanges": [{ "text": text }] });
            server.notify(json!({ "method": "textDocument/didChange", "params": change }));
        }
        Side { server: &mut server, user, text, uri }.answers(template)
    };
    let mut wrong = Vec::new();
    for template in [saved.to_string(), format!("{saved}{typed}")] {
        // The servers have nothing in common but the index.
        let [plain, raw] = std::thread::scope(|scope| users.each_ref().map(|user| scope.spawn(|| answers(user, &template))).map(|side| side.join().unwrap()));
        assert_eq!(plain.len(), raw.len());
        let differ = plain.iter().zip(&raw).filter(|(plain, raw)| plain.1 != raw.1);
        wrong.extend(differ.map(|((asked, plain), (_, raw))| {
            let [plain, raw] = [plain, raw].map(|answer| answer.to_string().chars().collect::<Vec<_>>());
            // From a little before the first difference.
            let from = plain.iter().zip(&raw).take_while(|(plain, raw)| plain == raw).count().saturating_sub(120);
            let [plain, raw] = [plain, raw].map(|answer| answer.into_iter().skip(from).take(400).collect::<String>());
            format!("{} {asked}\n    {plain}\n    {raw}", users[1].name)
        }));
    }
    assert!(wrong.is_empty(), "{} answers differ:\n{}", wrong.len(), wrong[..wrong.len().min(20)].join("\n"));
}

#[test]
fn test_a_name_that_newer_editions_have_to_write_raw() {
    compare([("gen", "2021"), ("r#gen", "2024")]);
}

#[test]
fn test_a_name_that_every_edition_has_to_write_raw() {
    compare([("typo", "2021"), ("r#type", "2021")]);
}

#[test]
fn test_a_raw_name_that_an_import_starts_with() {
    compare([("usd", "2021"), ("r#use", "2021")]);
}

#[test]
fn test_a_raw_name_that_bounds_start_with() {
    compare([("whera", "2021"), ("r#where", "2021")]);
}

#[test]
fn test_a_raw_name_that_a_function_starts_with() {
    compare([("fm", "2021"), ("r#fn", "2021")]);
}
