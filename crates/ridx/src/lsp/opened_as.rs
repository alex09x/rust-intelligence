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
//! paths of one file. A session without such a folder passes its messages through untouched.

use super::protocol::{path_to_uri, uri_to_path};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{RwLock, RwLockReadGuard};

struct Folder {
    /// Its URI as the client gave it, without a slash at the end.
    named: String,
    /// The URI of its real path; the same as `named` when the client opened that.
    real: String,
}

#[derive(Default)]
struct State {
    folders: Vec<Folder>,
    /// Documents the client opened by their real path all the same: their URI stays.
    opened_real: HashSet<String>,
}

#[derive(Default)]
pub struct OpenedAs(RwLock<State>);

/// The rest of `uri` under the folder `dir`: empty, or from its slash on.
fn under<'u>(uri: &'u str, dir: &str) -> Option<&'u str> {
    uri.strip_prefix(dir).filter(|rest| rest.is_empty() || rest.starts_with(['/', '#', '?']))
}

impl State {
    fn add(&mut self, uri: &str) {
        let named = uri.trim_end_matches('/');
        if named.is_empty() || self.folders.iter().any(|f| f.named == named) {
            return;
        }
        let path = uri_to_path(named);
        let real = path_to_uri(&ridx_format::canonicalize_best_effort(Path::new(&path)).to_string_lossy());
        // Another spelling of the same path (`c%3A` for `C:`) is no link.
        let named = if path_to_uri(&path).eq_ignore_ascii_case(&real) { real.clone() } else { named.to_string() };
        self.folders.push(Folder { named, real });
    }

    fn has_links(&self) -> bool {
        self.folders.iter().any(|f| f.named != f.real)
    }

    fn to_real(&self, uri: &str) -> Option<String> {
        let folder = self.folders.iter().filter(|f| under(uri, &f.named).is_some()).max_by_key(|f| f.named.len())?;
        (folder.named != folder.real).then(|| format!("{}{}", folder.real, &uri[folder.named.len()..]))
    }

    fn to_named(&self, uri: &str) -> Option<String> {
        if self.opened_real.contains(uri) {
            return None;
        }
        // The innermost folder names a file, and the real path when the client opened a folder by it too.
        let folder = self.folders.iter().filter(|f| under(uri, &f.real).is_some()).max_by_key(|f| (f.real.len(), f.named == f.real))?;
        (folder.named != folder.real).then(|| format!("{}{}", folder.named, &uri[folder.real.len()..]))
    }
}

/// Replaces the URIs of a message, among values and among keys (`changes` of an edit). Texts of files are no URIs, and
/// `data` comes back to the server as it was sent.
fn replace(value: &mut Value, with: &dyn Fn(&str) -> Option<String>) {
    match value {
        Value::String(s) if s.starts_with("file:") => {
            if let Some(new) = with(s) {
                *s = new;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| replace(v, with)),
        Value::Object(fields) => {
            for (key, v) in fields.iter_mut() {
                if !matches!(key.as_str(), "text" | "newText" | "data") {
                    replace(v, with);
                }
            }
            if fields.keys().any(|k| k.starts_with("file:")) {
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

    /// A message of the client, before the server sees it. Folders keep the name they were given: the server takes one
    /// out by the name it was added with.
    pub fn read(&self, msg: &mut Value) {
        let params = &msg["params"];
        match msg["method"].as_str() {
            Some("initialize") => {
                let mut state = self.0.write().unwrap_or_else(|e| e.into_inner());
                for folder in params["workspaceFolders"].as_array().into_iter().flatten() {
                    state.add(folder["uri"].as_str().unwrap_or(""));
                }
                state.add(params["rootUri"].as_str().unwrap_or(""));
                return;
            }
            Some("workspace/didChangeWorkspaceFolders") => {
                let mut state = self.0.write().unwrap_or_else(|e| e.into_inner());
                for folder in params["event"]["added"].as_array().into_iter().flatten() {
                    state.add(folder["uri"].as_str().unwrap_or(""));
                }
                return;
            }
            Some(method @ ("textDocument/didOpen" | "textDocument/didClose")) if self.state().has_links() => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                let mut state = self.0.write().unwrap_or_else(|e| e.into_inner());
                if method == "textDocument/didClose" {
                    state.opened_real.remove(&uri);
                } else if state.to_real(&uri).is_none() && state.to_named(&uri).is_some() {
                    state.opened_real.insert(uri);
                }
            }
            _ => {}
        }
        let state = self.state();
        if state.has_links() {
            replace(msg, &|uri| state.to_real(uri));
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
            replace(&mut msg, &|uri| state.to_named(uri));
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
        let mut init = json!({ "method": "initialize", "params": { "rootUri": link, "workspaceFolders": [{ "uri": format!("{link}/"), "name": "w" }] } });
        names.read(&mut init);
        assert_eq!(init["params"]["rootUri"], json!(link), "a folder keeps its name");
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
        let edit = sent(&names, &json!({ "id": 1, "result": { "changes": changes, "uri": real, "other": format!("{real}ity/a.rs"), "data": { "uri": real } } }));
        assert_eq!(edit["result"]["changes"][format!("{link}/src/lib.rs")][0]["newText"], json!(format!("{real}/y")));
        assert_eq!(edit["result"]["uri"], json!(link));
        assert_eq!(edit["result"]["other"], json!(format!("{real}ity/a.rs")), "a folder whose name begins the same");
        assert_eq!(edit["result"]["data"]["uri"], json!(real), "the server's own data");
    }

    #[test]
    fn test_what_the_client_opened_by_the_real_path_keeps_it() {
        let (_dir, real, link, names) = session();
        let file = format!("{real}/src/lib.rs");
        let doc = |method: &str| json!({ "method": method, "params": { "textDocument": { "uri": file } } });
        names.read(&mut doc("textDocument/didOpen"));
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(file));
        names.read(&mut doc("textDocument/didClose"));
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(format!("{link}/src/lib.rs")));
        // A folder inside, added by its real path: the innermost folder names a file.
        names.read(&mut json!({ "method": "workspace/didChangeWorkspaceFolders", "params": { "event": { "added": [{ "uri": format!("{real}/inner") }], "removed": [] } } }));
        assert_eq!(sent(&names, &json!({ "uri": format!("{real}/inner/a.rs") }))["uri"], json!(format!("{real}/inner/a.rs")));
        assert_eq!(sent(&names, &json!({ "uri": file }))["uri"], json!(format!("{link}/src/lib.rs")));
    }

    #[test]
    fn test_a_session_without_a_link_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let names = OpenedAs::default();
        names.read(&mut json!({ "method": "initialize", "params": { "rootUri": path_to_uri(dir.path().canonicalize().unwrap().to_str().unwrap()) } }));
        assert!(names.written(&[b"{}"]).is_none());
    }
}
