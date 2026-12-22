/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A folder the client opened through a symbolic link: the server works with the real path, the client keeps its own.
//!
//! The compiler, and so the index, names files by their real path. An answer with it opened a second buffer of a file
//! the client already had. The names are translated where messages come in and go out, so nothing between them sees two
//! paths of one file. A session without such a folder passes its messages through untouched. A link inside the folder is
//! not followed: files behind it have their real path in the answers.

use super::protocol::{path_to_uri, uri_to_path};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{RwLock, RwLockReadGuard};

struct Folder {
    /// Its URI as the client gave it, without a slash at the end.
    named: String,
    /// The same as the server spells a URI (`file://localhost/a%2Fb` and `file:///a/b` are one folder).
    path: String,
    /// The URI of its real path.
    real: String,
    /// The client took it out. Its documents keep their names until a folder of the session has the same real path.
    removed: bool,
}

impl Folder {
    fn is_link(&self) -> bool {
        !same(&self.path, &self.real)
    }
}

/// Whether two URIs, or their beginnings, are one path: Windows takes no notice of case.
fn same(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

struct Document {
    /// Its URI as the client gave it.
    named: String,
    /// Opened through a linked folder.
    by_link: bool,
    open: bool,
}

#[derive(Default)]
struct State {
    folders: Vec<Folder>,
    /// The documents opened, by the `key` of the URI the server has for them. They keep their names after they are closed:
    /// their diagnostics are cleared under the name they were sent with.
    opened: HashMap<String, Document>,
}

/// One for all URIs that are the `same`.
fn key(uri: &str) -> String {
    if cfg!(windows) {
        uri.to_ascii_lowercase()
    } else {
        uri.to_string()
    }
}

#[derive(Default)]
pub struct OpenedAs(RwLock<State>);

/// The rest of `uri` under the folder `dir`: empty, or from its slash on.
fn under<'u>(uri: &'u str, dir: &str) -> Option<&'u str> {
    let (head, rest) = (uri.get(..dir.len())?, uri.get(dir.len()..)?);
    (same(head, dir) && (rest.is_empty() || rest.starts_with(['/', '#', '?']))).then_some(rest)
}

impl State {
    fn add(&mut self, uri: &str) {
        let named = uri.trim_end_matches('/');
        // Not a file, or the root of the file system, which is no link.
        if !named.starts_with("file:/") {
            return;
        }
        let path = uri_to_path(named);
        let real = path_to_uri(&ridx_format::canonicalize_best_effort(Path::new(&path)).to_string_lossy());
        // Added again: a link may lead elsewhere by now.
        self.folders.retain(|f| f.named != named);
        self.folders.push(Folder { named: named.to_string(), path: path_to_uri(&path), real, removed: false });
        // The folders name again what its name no longer leads to, and what was closed in a folder taken out.
        let mut opened = std::mem::take(&mut self.opened);
        opened.retain(|real, d| {
            let named = path_to_uri(&uri_to_path(&d.named));
            let kept = d.open || self.folders.iter().any(|f| !f.removed && under(&named, &f.path).is_some());
            !d.by_link || (kept && self.to_real(&d.named).is_some_and(|now| key(&now) == *real))
        });
        self.opened = opened;
    }

    fn remove(&mut self, uri: &str) {
        let named = uri.trim_end_matches('/');
        self.folders.iter_mut().filter(|f| f.named == named).for_each(|f| f.removed = true);
    }

    fn has_links(&self) -> bool {
        self.folders.iter().any(Folder::is_link)
    }

    fn to_real(&self, uri: &str) -> Option<String> {
        if !uri.starts_with("file:") {
            return None;
        }
        let uri = path_to_uri(&uri_to_path(uri));
        let folder = self.folders.iter().filter(|f| under(&uri, &f.path).is_some()).max_by_key(|f| (!f.removed, f.path.len()))?;
        folder.is_link().then(|| format!("{}{}", folder.real, &uri[folder.path.len()..]))
    }

    fn to_named(&self, uri: &str) -> Option<String> {
        if let Some(document) = self.opened.get(&key(uri)) {
            return Some(document.named.clone());
        }
        // The innermost folder names a file, and the real path when the client opened a folder by it too.
        let folder = self.folders.iter().filter(|f| under(uri, &f.real).is_some()).max_by_key(|f| (!f.removed, f.real.len(), !f.is_link()))?;
        folder.is_link().then(|| format!("{}{}", folder.named, &uri[folder.real.len()..]))
    }
}

/// Replaces the URIs of `value`, the field `key` of a message: only what the protocol has a URI in. An `id`, a message
/// or the text of a file may look like one, and `data` comes back to the server as it was sent.
fn replace(key: &str, value: &mut Value, with: &dyn Fn(&str) -> Option<String>) {
    match value {
        Value::String(s) if key.ends_with("uri") || key.ends_with("Uri") || matches!(key, "target" | "arguments") => {
            if let Some(new) = with(s) {
                *s = new;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| replace(key, v, with)),
        Value::Object(fields) => {
            fields.iter_mut().filter(|(k, _)| *k != "data").for_each(|(k, v)| replace(k, v, with));
            if matches!(key, "changes" | "relatedDocuments") {
                *fields = std::mem::take(fields).into_iter().map(|(k, v)| (with(&k).unwrap_or(k), v)).collect::<Map<_, _>>();
            }
        }
        _ => {}
    }
}

impl OpenedAs {
    fn state(&self) -> RwLockReadGuard<'_, State> {
        self.0.read().unwrap_or_else(|e| e.into_inner())
    }

    /// The folders of an `initialize` the server accepted: those `Folders::add_initialize` takes.
    pub fn initialized(&self, msg: &Value) {
        let params = &msg["params"];
        let mut state = self.0.write().unwrap_or_else(|e| e.into_inner());
        if let Some(folders) = params["workspaceFolders"].as_array().filter(|a| !a.is_empty()) {
            folders.iter().filter_map(|f| f["uri"].as_str()).for_each(|uri| state.add(uri));
        } else if let Some(uri) = params["rootUri"].as_str() {
            state.add(uri);
        } else if let Some(path) = params["rootPath"].as_str() {
            state.add(&path_to_uri(path));
        }
    }

    /// A message of the client, when its turn comes: the answers to those before it are written by then. Folders keep
    /// the name they were given: the server takes one out by the name it was added with.
    pub fn read(&self, msg: &mut Value) {
        let params = &msg["params"];
        match msg["method"].as_str() {
            Some("initialize") => return,
            Some("workspace/didChangeWorkspaceFolders") => {
                let mut state = self.0.write().unwrap_or_else(|e| e.into_inner());
                for folder in params["event"]["removed"].as_array().into_iter().flatten() {
                    state.remove(folder["uri"].as_str().unwrap_or(""));
                }
                for folder in params["event"]["added"].as_array().into_iter().flatten() {
                    state.add(folder["uri"].as_str().unwrap_or(""));
                }
                return;
            }
            Some("textDocument/didOpen") => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
                let mut state = self.0.write().unwrap_or_else(|e| e.into_inner());
                // Without a link, as the server spells it in an answer: a folder with a link to it may be added later.
                let real = state.to_real(uri);
                let document = Document { named: uri.to_string(), by_link: real.is_some(), open: true };
                state.opened.insert(key(&real.unwrap_or_else(|| path_to_uri(&uri_to_path(uri)))), document);
            }
            Some("textDocument/didClose") => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
                let mut state = self.0.write().unwrap_or_else(|e| e.into_inner());
                state.opened.values_mut().filter(|d| d.named == uri).for_each(|d| d.open = false);
            }
            _ => {}
        }
        let state = self.state();
        if state.has_links() {
            replace("", msg, &|uri| state.to_real(uri));
        }
    }

    /// The bodies of messages to the client, with its own paths; `None` when it opened no folder through a link.
    pub fn written(&self, bodies: &[&[u8]]) -> Option<Vec<u8>> {
        let state = self.state();
        if !state.has_links() {
            return None;
        }
        let mut out = Vec::new();
        for body in bodies {
            let mut msg: Value = serde_json::from_slice(body).ok()?;
            replace("", &mut msg, &|uri| state.to_named(uri));
            let body = msg.to_string();
            out.extend_from_slice(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
        }
        Some(out)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;

    /// `(real, link)` of a folder, and a session that opened the link.
    fn session() -> (tempfile::TempDir, String, String, OpenedAs) {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(base.join("real/inner")).unwrap();
        std::os::unix::fs::symlink(base.join("real"), base.join("a link")).unwrap();
        let (real, link) = (path_to_uri(base.join("real").to_str().unwrap()), path_to_uri(base.join("a link").to_str().unwrap()));
        let names = OpenedAs::default();
        // The real path in `rootUri` stands back behind the folders.
        names.initialized(&json!({ "method": "initialize", "params": { "rootUri": real, "workspaceFolders": [{ "uri": format!("{link}/"), "name": "w" }] } }));
        (dir, real, link, names)
    }

    fn sent(names: &OpenedAs, msg: &Value) -> Value {
        let out = names.written(&[msg.to_string().as_bytes()]).expect("a session with a link");
        let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        assert_eq!(out[..at], *format!("Content-Length: {}", out.len() - at - 4).as_bytes());
        serde_json::from_slice(&out[at + 4..]).unwrap()
    }

    #[test]
    fn test_messages_name_files_as_the_client_opened_them() {
        let (_dir, real, link, names) = session();
        let mut ask = json!({ "method": "textDocument/hover", "params": { "textDocument": { "uri": format!("{link}/src/lib.rs") }, "text": format!("{link}/x") } });
        names.read(&mut ask);
        assert_eq!(ask["params"], json!({ "textDocument": { "uri": format!("{real}/src/lib.rs") }, "text": format!("{link}/x") }));
        let mut changes = Map::new();
        changes.insert(format!("{real}/src/lib.rs"), json!([{ "newText": format!("{real}/y") }]));
        let result =
            json!({ "changes": changes, "uri": real, "targetUri": format!("{real}ity/a.rs"), "data": { "uri": real }, "message": real, "arguments": [real, { "uri": real }] });
        let edit = sent(&names, &json!({ "id": real, "result": result }));
        assert_eq!(edit["result"]["changes"][format!("{link}/src/lib.rs")][0]["newText"], json!(format!("{real}/y")));
        assert_eq!(edit["result"]["uri"], json!(link));
        assert_eq!(edit["result"]["arguments"], json!([link, { "uri": link }]));
        assert_eq!(edit["result"]["targetUri"], json!(format!("{real}ity/a.rs")), "a folder whose name begins the same");
        assert_eq!(edit["result"]["data"]["uri"], json!(real), "the server's own data");
        assert_eq!((&edit["id"], &edit["result"]["message"]), (&json!(real), &json!(real)), "no URIs, whatever they look like");
        // Other spellings of the link's URI.
        for other in [link.replacen("file://", "file://localhost", 1), link.replace("link", "%6Cink")] {
            let mut ask = json!({ "method": "textDocument/hover", "params": { "textDocument": { "uri": format!("{other}/a.rs") } } });
            names.read(&mut ask);
            assert_eq!(ask["params"]["textDocument"]["uri"], json!(format!("{real}/a.rs")), "{other}");
        }
    }

    #[test]
    fn test_a_folder_taken_out_gives_way_to_the_next() {
        let (dir, real, link, names) = session();
        let change = |added: &[&str], removed: &[&str]| {
            let of = |uris: &[&str]| uris.iter().map(|u| json!({ "uri": u })).collect::<Vec<_>>();
            json!({ "method": "workspace/didChangeWorkspaceFolders", "params": { "event": { "added": of(added), "removed": of(removed) } } })
        };
        let file = |dir: &str| json!(format!("{dir}/a.rs"));
        names.read(&mut change(&[], &[&link]));
        assert_eq!(sent(&names, &json!({ "uri": file(&real) }))["uri"], file(&link), "its diagnostics are cleared under its name");
        let base = dir.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(base.join("real"), base.join("next")).unwrap();
        let next = path_to_uri(base.join("next").to_str().unwrap());
        names.read(&mut change(&[&next], &[]));
        assert_eq!(sent(&names, &json!({ "uri": file(&real) }))["uri"], file(&next));
        // A link to a folder inside, taken out: the folder around it names its files.
        std::os::unix::fs::symlink(base.join("real/inner"), base.join("short")).unwrap();
        let short = path_to_uri(base.join("short").to_str().unwrap());
        names.read(&mut change(&[&short], &[]));
        assert_eq!(sent(&names, &json!({ "uri": file(&format!("{real}/inner")) }))["uri"], file(&short));
        names.read(&mut change(&[], &[&short]));
        assert_eq!(sent(&names, &json!({ "uri": file(&format!("{real}/inner")) }))["uri"], file(&format!("{next}/inner")));
        // The link leads elsewhere when it comes back.
        std::fs::create_dir(base.join("moved")).unwrap();
        std::fs::remove_file(base.join("a link")).unwrap();
        std::os::unix::fs::symlink(base.join("moved"), base.join("a link")).unwrap();
        names.read(&mut change(&[&link], &[&next]));
        let moved = path_to_uri(base.join("moved").to_str().unwrap());
        assert_eq!(sent(&names, &json!({ "uri": file(&moved) }))["uri"], file(&link));
    }

    #[test]
    fn test_what_the_client_opened_by_the_real_path_keeps_it() {
        let (_dir, real, link, names) = session();
        let file = format!("{real}/src/lib.rs");
        let open = |uri: &str| json!({ "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri } } });
        let other = file.replacen("file://", "file://localhost", 1);
        names.read(&mut open(&other));
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(other));
        names.read(&mut open(&format!("{link}/src/lib.rs")));
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(format!("{link}/src/lib.rs")));
        // Opened before the folder was: it keeps its name too.
        let (_dir, real, link, _) = session();
        let (names, file) = (OpenedAs::default(), format!("{real}/src/lib.rs"));
        names.read(&mut open(&file));
        names.initialized(&json!({ "params": { "rootUri": link } }));
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(file));
        names.read(&mut open(&format!("{link}/src/lib.rs")));
        // A folder inside, added by its real path: the innermost folder names a file.
        names.read(&mut json!({ "method": "workspace/didChangeWorkspaceFolders", "params": { "event": { "added": [{ "uri": format!("{real}/inner") }], "removed": [] } } }));
        assert_eq!(sent(&names, &json!({ "uri": format!("{real}/inner/a.rs") }))["uri"], json!(format!("{real}/inner/a.rs")));
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(format!("{link}/src/lib.rs")));
    }

    #[test]
    fn test_an_open_document_is_named_letter_for_letter() {
        let (dir, real, link, names) = session();
        let (file, other) = (format!("{real}/src/lib.rs"), format!("{link}/src/%6Cib.rs"));
        let of = |method: &str| json!({ "method": method, "params": { "textDocument": { "uri": other } } });
        names.read(&mut of("textDocument/didOpen"));
        let mut changes = Map::new();
        changes.insert(file.clone(), json!([]));
        assert_eq!(sent(&names, &json!({ "changes": changes }))["changes"], json!({ other.as_str(): [] }));
        // Closed: its diagnostics are cleared under the name they had.
        names.read(&mut of("textDocument/didClose"));
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(other));
        let change = |added: &[&str], removed: &[&str]| {
            let of = |uris: &[&str]| uris.iter().map(|u| json!({ "uri": u })).collect::<Vec<_>>();
            names.read(&mut json!({ "method": "workspace/didChangeWorkspaceFolders", "params": { "event": { "added": of(added), "removed": of(removed) } } }));
        };
        let other_folder = format!("{real}/inner");
        change(&[&other_folder], &[]);
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(other), "a folder that has nothing to do with it");
        change(&[&link], &[&link]);
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(other), "in one message it never left");
        // Its folder is taken out: the next change lets its name go.
        change(&[], &[&link]);
        change(&[&other_folder], &[]);
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(format!("{link}/src/lib.rs")));
        // Open while the link is led elsewhere: its name is another file's now.
        change(&[&link], &[&other_folder]);
        names.read(&mut of("textDocument/didOpen"));
        change(&[&link], &[]);
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(other));
        let base = dir.path().canonicalize().unwrap();
        std::fs::remove_file(base.join("a link")).unwrap();
        std::os::unix::fs::symlink(base.join("real/inner"), base.join("a link")).unwrap();
        change(&[&link], &[]);
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(file));
        assert_eq!(sent(&names, &json!({ "uri": format!("{real}/inner/src/lib.rs") }))["uri"], json!(format!("{link}/src/lib.rs")));
    }

    #[test]
    fn test_a_client_that_gives_only_a_root_path() {
        let (dir, real, link, _) = session();
        let names = OpenedAs::default();
        names.initialized(&json!({ "method": "initialize", "params": { "rootUri": null, "rootPath": dir.path().canonicalize().unwrap().join("a link") } }));
        assert_eq!(sent(&names, &json!({ "uri": real }))["uri"], json!(link));
    }

    #[test]
    fn test_a_session_without_a_link_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let names = OpenedAs::default();
        names.initialized(&json!({ "method": "initialize", "params": { "rootUri": path_to_uri(dir.path().canonicalize().unwrap().to_str().unwrap()) } }));
        assert!(names.written(&[b"{}"]).is_none());
        names.initialized(&json!({ "method": "initialize", "params": { "rootUri": "file:///" } }));
        assert!(names.written(&[b"{}"]).is_none(), "the root of the file system");
    }
}
