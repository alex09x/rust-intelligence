/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Parameter-name hints follow the edit: in Zed on shop, after a line above moved the calls of a test down by one,
//! `name:` / `price:` showed on the line below the call they belong to (the index was asked at the live line) and the
//! call itself had none.

use super::failed_build_tests::{index_opts, write_native_and_app};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use serde_json::json;

const APP: &str = "pub fn price(name: &str, cents: u64) -> u64 {\n    name.len() as u64 + cents\n}\npub fn run() -> u64 {\n    let a = price(\"tea\", 1000);\n    let b = 7;\n    a + b + native::native_api() as u64\n}\n";

#[test]
fn devroute_inlay_calls_and_chains() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_inlay_calls");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    let app = r#"
pub struct Widget(i32);
trait Draw {
    fn label(&self, text: &str);
    fn move_to(&self, left: i32, top: i32);
}
macro_rules! draw {
    () => { impl Draw for Widget {
        fn label(&self, text: &str) {}
        fn move_to(&self, left: i32, top: i32) {}
    }};
}
draw!();
unsafe extern "system" { fn FooBarW(h: isize, opt: u32, buf: *const u8, len: u32); }
pub fn run() {
    let w = Widget(0);
    w.label("hi");
    w.move_to(4, 5);
    unsafe { FooBarW(0, 39, std::ptr::null(), 0); }
    let install = |button: &mut u8| *button += 1;
    install(&mut 0);
    let alias = install;
    let install = |target: i32| target;
    alias(&mut 1);
    install(2);
    let it = [1, 2, 3].into_iter()
        .filter(|v| *v > 0)
        .map(|v| v + 1);
    let _ = it.count();
    #[cfg(any())] { std::process::Command::new("off"); }
    std::process::Command::new("on");
}
"#;
    write_native_and_app(&ws, app);
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index");
    let mut server = Server::start(&ws);
    let uri = server.open_with(&ws.join("app/src/lib.rs"), app);
    let range = json!({"start": {"line": 0, "character": 0}, "end": {"line": app.lines().count(), "character": 0}});
    let res = server.send(json!({ "method": "textDocument/inlayHint", "params": { "textDocument": { "uri": uri }, "range": range } }));
    let hints = res["result"].as_array().unwrap();
    let labels = |part: &str, kind: u64| {
        let line = app.lines().position(|l| l.contains(part)).unwrap() as u64;
        hints.iter().filter(|h| h["position"]["line"] == line && h["kind"] == kind).map(|h| h["label"].as_str().unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(labels("w.label", 2), ["text:"], "{hints:?}");
    assert_eq!(labels("w.move_to", 2), ["left:", "top:"]);
    assert!(labels("Widget(0)", 2).is_empty());
    assert_eq!(labels("FooBarW(0", 2), ["h:", "opt:", "buf:", "len:"]);
    assert_eq!(labels("install(&", 2), ["button:"]);
    assert_eq!(labels("alias(&", 2), ["button:"]);
    assert_eq!(labels("install(2)", 2), ["target:"]);
    assert_eq!(labels("let install", 1), [": impl Fn(&mut u8)"]);
    assert!(labels("let it", 1).contains(&": impl Iterator<Item = i32>"));
    assert!(labels(".filter", 1).contains(&"impl Iterator<Item = i32>"));
    assert!(labels("\"off\"", 2).is_empty());
    assert_eq!(labels("\"on\"", 2), ["program:"]);
}

#[test]
fn test_parameter_hints_follow_lines_added_above() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_inlay_shift");
    let (ws, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write_native_and_app(&ws, APP);
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index");
    let mut server = Server::start(&ws);
    let edited = format!("// a line typed above\n{APP}");
    let uri = server.open_with(&ws.join("app/src/lib.rs"), &edited);
    let res = server.send(json!({ "method": "textDocument/inlayHint", "params": { "textDocument": { "uri": uri }, "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 9, "character": 0 } } } }));
    let params: Vec<(u64, String)> = res["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["kind"] == 2)
        .map(|h| (h["position"]["line"].as_u64().unwrap(), h["label"].as_str().unwrap_or_default().to_string()))
        .collect();
    let call_line = edited.lines().position(|l| l.contains("price(\"tea\"")).unwrap() as u64;
    assert_eq!(params, [(call_line, "name:".to_string()), (call_line, "cents:".to_string())], "on the call's live line: {res}");

    // Hover on the binding of that line shows its type, as in a clean buffer.
    let hover = server.send(json!({ "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": call_line, "character": 8 } } }));
    let text = hover["result"]["contents"]["value"].as_str().unwrap_or_default();
    assert!(text.contains("let a: u64"), "the binding's type: {hover}");

    // A `let a` typed above, shadowing the indexed one: `a` on the unchanged line below is the new binding, which the
    // index does not know, not the old `u64`.
    let shadowed = edited.replace("    let b = 7;\n", "    let a = \"shadow\";\n    let b = 7;\n");
    let uri = server.open_with(&ws.join("app/src/lib.rs"), &shadowed);
    let use_line = shadowed.lines().position(|l| l.trim_start().starts_with("a + b")).unwrap() as u32;
    let hover = server.send(json!({ "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": use_line, "character": 4 } } }));
    let text = hover["result"]["contents"]["value"].as_str().unwrap_or_default();
    assert!(!text.contains("u64"), "not the shadowed binding's type: {hover}");
}
