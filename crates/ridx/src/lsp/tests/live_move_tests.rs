/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Query a move with the compiler index held at its pre-edit generation.
use crate::lsp::{dispatch::dispatch_lsp_message, protocol::path_to_uri, LifecycleManager, MultiRootWorkspace};
use crate::overlay::OverlayManager;
use ridx_format::{normalized_source_hash, IndexWriter};
use serde_json::{json, Value};
use std::fs;

const ITEM: &str = "pub struct Q<T> {\n    pub x: T,\n}\n";
const REST: &str = "impl<T> Q<T> { pub fn f(&self) {} }\npub fn parse() -> Q<u32> { Q { x: 1 } }\n";

#[test]
fn a_moved_item_is_visible_before_any_compiler_response() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let src = root.join("src/m");
    fs::create_dir_all(&src).unwrap();
    fs::write(root.join("src/lib.rs"), "pub mod m;").unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname='sample'\nversion='0.1.0'\n").unwrap();
    let a = src.join("a.rs");
    let b = src.join("b.rs");
    let parent = src.join("mod.rs");
    let uri = |p: &std::path::Path| path_to_uri(p.to_str().unwrap());
    let before = format!("{ITEM}{REST}");
    let mut index = IndexWriter::new("sample", "0.1.0");
    let snapshots = root.join("target/ridx/sources");
    fs::create_dir_all(&snapshots).unwrap();
    for (path, text) in [(&a, before.as_str()), (&parent, "pub mod a;")] {
        let hash = normalized_source_hash(text.as_bytes());
        fs::write(path, text).unwrap();
        fs::write(snapshots.join(format!("{hash:016x}.rs")), text).unwrap();
        index.get_or_insert_file(path.to_str().unwrap());
        index.add_file_hash(path.to_str().unwrap(), hash);
    }
    index.write_to(&mut fs::File::create(root.join("target/ridx/sample.ridx")).unwrap()).unwrap();
    let mut mr = MultiRootWorkspace::new();
    assert!(mr.add_root(root.clone()));
    let mut lc = LifecycleManager::new();
    lc.handle_initialize(&json!({"params":{"capabilities":{}}})).unwrap();
    let mut ov = OverlayManager::new();
    let mut send = |method: &str, params: Value| {
        let mut out = Vec::new();
        let mut msg = json!({"jsonrpc":"2.0","method":method,"params":params});
        let request = !method.contains("/did");
        if request {
            msg["id"] = json!(5);
        }
        dispatch_lsp_message(msg, &mut out, &mut lc, &mut mr, &mut ov, &Default::default(), None).unwrap();
        if !request {
            return Value::Null;
        }
        let s = String::from_utf8(out).unwrap();
        let res: Value = serde_json::from_str(s.rsplit("\r\n\r\n").next().unwrap()).unwrap();
        res
    };
    fs::write(&parent, "pub mod a; pub mod b;").unwrap();
    fs::write(&b, ITEM).unwrap();
    let after = format!("use crate::m::b::Q;\n{REST}");
    fs::write(&a, &after).unwrap();
    for (p, text) in [(&a, after.as_str()), (&b, ITEM), (&parent, "pub mod a; pub mod b;")] {
        send("textDocument/didOpen", json!({"textDocument":{"uri":uri(p),"version":1,"text":text,"languageId":"rust"}}));
    }
    let query = json!({"textDocument":{"uri":uri(&a)},"position":{"line":1,"character":8}});
    let other = json!({"textDocument":{"uri":uri(&a)},"position":{"line":2,"character":8}});
    assert_eq!(send("textDocument/definition", other)["result"]["range"]["start"], json!({"line":2,"character":7}));
    for method in ["definition", "declaration", "typeDefinition"] {
        let r = send(&format!("textDocument/{method}"), query.clone());
        assert_eq!(r["result"]["uri"], uri(&b), "{method}: {r}");
        assert_eq!(r["result"]["range"]["start"], json!({"line":0,"character":11}));
    }
    assert!(send("textDocument/hover", query.clone())["result"].to_string().contains("struct Q"));
    let refs = send("textDocument/references", query.clone());
    assert_eq!(refs["result"].as_array().unwrap().len(), 5, "{refs}");
    let impls = send("textDocument/implementation", query.clone());
    assert_eq!(impls["result"][0]["range"]["start"]["line"], 1);
    let highlights = send("textDocument/documentHighlight", query.clone());
    assert_eq!(highlights["result"].as_array().unwrap().len(), 4);
    let mut omit = query.clone();
    omit["context"] = json!({"includeDeclaration":false});
    assert_eq!(send("textDocument/references", omit)["result"].as_array().unwrap().len(), 4);
    let completion = send("textDocument/completion", json!({"textDocument":{"uri":uri(&a)},"position":{"line":1,"character":9}}));
    let result = &completion["result"];
    assert!(result.get("items").unwrap_or(result).as_array().unwrap().iter().any(|i| i["label"] == "Q" && i["data"]["ridxDecl"]["file"] == b.to_str().unwrap()), "{result}");
    assert_eq!(send("workspace/symbol", json!({"query":"Q"}))["result"][0]["location"]["uri"], uri(&b));
    assert_eq!(send("textDocument/rename", query.clone())["error"]["code"], -32801);
    send("textDocument/didChange", json!({"textDocument":{"uri":uri(&b),"version":2},"contentChanges":[{"text":format!("// unsaved\n{ITEM}")}]}));
    assert_eq!(send("textDocument/definition", query.clone())["result"]["range"]["start"]["line"], 1);
    send("textDocument/didClose", json!({"textDocument":{"uri":uri(&b)}}));
    assert_eq!(send("textDocument/definition", query.clone())["result"]["range"]["start"]["line"], 0);
    // Move parse as well, with the first build still outstanding.
    let (left, func) = after.split_once("pub fn parse").unwrap();
    let next = format!("{left}use crate::m::b::parse;\npub fn call() {{ parse(); }}\n");
    send("textDocument/didChange", json!({"textDocument":{"uri":uri(&a),"version":2},"contentChanges":[{"text":next}]}));
    send("textDocument/didOpen", json!({"textDocument":{"uri":uri(&b),"version":1,"text":format!("{ITEM}pub fn parse{func}")}}));
    let call = json!({"textDocument":{"uri":uri(&a)},"position":{"line":3,"character":17}});
    let target = send("textDocument/definition", call);
    assert_eq!(target["result"]["uri"], uri(&b), "{target}");
    assert_eq!(target["result"]["range"]["start"]["line"], 3);
    assert_eq!(send("textDocument/definition", query)["result"]["uri"], uri(&b));
}
