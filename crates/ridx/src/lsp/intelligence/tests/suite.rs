/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::setup_test_intelligence;
use crate::lsp::intelligence::*;
use serde_json::json;
use std::fs;

#[test]
fn test_hover_clean_and_overlay() {
    let (temp_dir, ws, mut overlay_mgr, mut conv) = setup_test_intelligence();
    let file_path = temp_dir.join("src/lib.rs");
    let uri = format!("file://{}", file_path.to_str().unwrap());

    // 1. Workspace hover hit (clean buffer)
    let req = json!({
        "params": {
            "textDocument": { "uri": &uri },
            "position": { "line": 0, "character": 10 }
        }
    });
    let h_res = handle_hover(&req, Some(&ws), &overlay_mgr, &mut conv).unwrap();
    assert!(!h_res.is_null());
    assert!(h_res["contents"]["value"].as_str().unwrap().contains("calculate"));

    // 2. Overlay hover hit (dirty buffer)
    overlay_mgr.open_document(&uri, file_path.to_str().unwrap(), 1, "fn local_work() -> bool { true }\n".to_string());
    overlay_mgr.update(file_path.to_str().unwrap(), 2, "// dirty\nfn local_work() -> bool { true }\n".to_string());
    let req_ov = json!({
        "params": {
            "textDocument": { "uri": &uri },
            "position": { "line": 1, "character": 4 }
        }
    });
    let h_ov = handle_hover(&req_ov, Some(&ws), &overlay_mgr, &mut conv).unwrap();
    assert!(!h_ov.is_null());

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_completion_scoping() {
    let (temp_dir, ws, mut overlay_mgr, mut conv) = setup_test_intelligence();
    let file_path = temp_dir.join("src/lib.rs");
    let uri = format!("file://{}", file_path.to_str().unwrap());

    // Completion with nested function: should not leak nested item to sibling
    let code = "fn first() {\n    fn helper() {}\n    hel\n}\nfn second() {\n    hel\n}\n";
    overlay_mgr.open_document(&uri, file_path.to_str().unwrap(), 1, code.to_string());

    // In first(), helper() should be suggested
    let comp_in_first = json!({
        "params": {
            "textDocument": { "uri": &uri },
            "position": { "line": 2, "character": 7 }
        }
    });
    let res_first = handle_completion(&comp_in_first, Some(&ws), &overlay_mgr, &mut conv).unwrap();
    assert!(res_first["items"].as_array().unwrap().iter().any(|i| i["label"] == "helper"));

    // In second(), helper() should NOT be suggested
    let comp_in_second = json!({
        "params": {
            "textDocument": { "uri": &uri },
            "position": { "line": 5, "character": 7 }
        }
    });
    let res_second = handle_completion(&comp_in_second, Some(&ws), &overlay_mgr, &mut conv).unwrap();
    assert!(!res_second["items"].as_array().unwrap().iter().any(|i| i["label"] == "helper"));

    // Completion with empty overlay manager (disk fallback)
    let empty_ov = crate::overlay::OverlayManager::new();
    let res_disk = handle_completion(&comp_in_first, Some(&ws), &empty_ov, &mut conv).unwrap();
    assert!(!res_disk["items"].as_array().unwrap().is_empty());

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_signature_help_multiline() {
    let (temp_dir, ws, mut overlay_mgr, mut conv) = setup_test_intelligence();
    let file_path = temp_dir.join("src/lib.rs");
    let uri = format!("file://{}", file_path.to_str().unwrap());

    let call_code = "fn test() {\n    calculate(\n        10,\n        20,\n    );\n}\n";
    overlay_mgr.open_document(&uri, file_path.to_str().unwrap(), 1, call_code.to_string());

    // Cursor at line 3, character 10 (on second argument `20`)
    let sig_req = json!({
        "params": {
            "textDocument": { "uri": &uri },
            "position": { "line": 3, "character": 10 }
        }
    });
    let sig_res = handle_signature_help(&sig_req, Some(&ws), &overlay_mgr, &mut conv).unwrap();
    assert!(!sig_res.is_null());
    assert_eq!(sig_res["activeParameter"], 1);

    // In Zed with signature help shown automatically: the cursor in a function's own parameter list showed its
    // signature. A declaration is no call (rust-analyzer shows nothing); the call below it still is.
    // `User` is an indexed struct, so each body below would show `struct User { … }` without the check (review of
    // 24fb28b8: generic, trait and path-qualified impls and a body after `-> User` still did).
    let decl = "pub fn calculate(a: i32, b: i32) -> i32 { a + b }\npub struct User { pub id: u64 }\nimpl<T> Clone for User { }\nimpl crate::User { }\nfn t() -> User { calculate(1, 2); User { id: 1 } }\n";
    overlay_mgr.open_document(&uri, file_path.to_str().unwrap(), 2, decl.to_string());
    let at = |line: u32, character: u32, conv: &mut _| {
        let req = json!({ "params": { "textDocument": { "uri": &uri }, "position": { "line": line, "character": character } } });
        handle_signature_help(&req, Some(&ws), &overlay_mgr, conv).unwrap()
    };
    assert!(at(0, 21, &mut conv).is_null(), "in `fn calculate(a: i32, …)`");
    assert!(at(1, 18, &mut conv).is_null(), "in `struct User {{ … }}`");
    assert!(at(2, 25, &mut conv).is_null(), "in `impl<T> Clone for User {{ … }}`");
    assert!(at(3, 19, &mut conv).is_null(), "in `impl crate::User {{ … }}`");
    assert!(at(4, 17, &mut conv).is_null(), "in the body of `fn t() -> User`");
    assert!(!at(4, 27, &mut conv).is_null(), "in the call `calculate(1, 2)`");
    assert!(!at(4, 41, &mut conv).is_null(), "in the literal `User {{ id: 1 }}`");

    let _ = fs::remove_dir_all(&temp_dir);
}

/// In Zed on BTCR a click on `usize` in `pub samples: usize` did nothing, and hover there was empty: no item declares
/// a primitive. As rust-analyzer does, both go to its documentation module in `core`.
#[test]
fn test_a_primitive_type_goes_to_its_docs_in_core() {
    let (temp_dir, ws, mut overlay_mgr, mut conv) = setup_test_intelligence();
    let file_path = temp_dir.join("src/lib.rs");
    let uri = format!("file://{}", file_path.to_str().unwrap());
    overlay_mgr.open_document(&uri, file_path.to_str().unwrap(), 1, "pub struct M {\n    pub samples: usize,\n    pub u8: u8,\n}\n".to_string());
    let req = |line: u32, character: u32| json!({ "params": { "textDocument": { "uri": &uri }, "position": { "line": line, "character": character } } });

    let def = crate::lsp::navigation::handle_definition(&req(1, 19), Some(&ws), &overlay_mgr, &mut conv);
    assert!(def["uri"].as_str().unwrap().ends_with("library/core/src/primitive_docs.rs"), "{def}");
    let docs = std::fs::read_to_string(super::super::super::protocol::uri_to_path(def["uri"].as_str().unwrap())).unwrap();
    let line = docs.lines().nth(def["range"]["start"]["line"].as_u64().unwrap() as usize).unwrap();
    let (s, e) = (def["range"]["start"]["character"].as_u64().unwrap() as usize, def["range"]["end"]["character"].as_u64().unwrap() as usize);
    assert_eq!(&line[s..e], "usize");
    assert_eq!(line.trim(), "#[rustc_doc_primitive = \"usize\"]");

    let hover = handle_hover(&req(1, 19), Some(&ws), &overlay_mgr, &mut conv).unwrap();
    let text = hover["contents"]["value"].as_str().unwrap();
    assert!(text.starts_with("```rust\nusize\n```") && text.contains("pointer-sized unsigned integer"), "{text}");

    // Review of 19d427d9: in `src/lib.rs` the index answered at (2, 9) before step 4 ran; a file it never compiled
    // reaches it. A field named `u8`, a string and a raw identifier name no primitive; the field's type does.
    let other = temp_dir.join("src/other.rs");
    let other_uri = format!("file://{}", other.to_str().unwrap());
    overlay_mgr.open_document(&other_uri, other.to_str().unwrap(), 1, "pub struct N {\n    pub u8: u8,\n}\nconst S: &str = \"usize\";\nfn r#str() {}\n".to_string());
    let def_at = |line: u32, character: u32, conv: &mut _| {
        let r = json!({ "params": { "textDocument": { "uri": &other_uri }, "position": { "line": line, "character": character } } });
        crate::lsp::navigation::handle_definition(&r, Some(&ws), &overlay_mgr, conv)["uri"].as_str().unwrap_or("").to_string()
    };
    assert!(def_at(1, 13, &mut conv).ends_with("primitive_docs.rs"), "the field's type");
    assert!(!def_at(1, 8, &mut conv).ends_with("primitive_docs.rs"), "a field named `u8`");
    assert!(!def_at(3, 19, &mut conv).ends_with("primitive_docs.rs"), "a string");
    assert!(!def_at(4, 6, &mut conv).ends_with("primitive_docs.rs"), "a raw identifier");

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_inlay_hints_and_inline() {
    let (temp_dir, ws, mut overlay_mgr, _conv) = setup_test_intelligence();
    let file_path = temp_dir.join("src/lib.rs");
    let uri = format!("file://{}", file_path.to_str().unwrap());

    let hint_req = json!({
        "params": {
            "textDocument": { "uri": &uri },
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": 2, "character": 0 }
            }
        }
    });
    let hints = handle_inlay_hint(&hint_req, Some(&ws), &overlay_mgr).unwrap();
    assert!(hints.is_array());

    // Non-existent file
    let missing_hint = json!({
        "params": {
            "textDocument": { "uri": "file:///nonexistent/file.rs" },
            "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 1, "character": 0 } }
        }
    });
    assert_eq!(handle_inlay_hint(&missing_hint, Some(&ws), &overlay_mgr).unwrap(), json!([]));

    // Inlay hints with inferred type on `let mut x = ...`
    let code_with_let = "   let calculate = 100;\n";
    overlay_mgr.open_document(&uri, file_path.to_str().unwrap(), 1, code_with_let.to_string());
    let req_let = json!({
        "params": {
            "textDocument": { "uri": &uri },
            "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 20 } }
        }
    });
    let res_let = handle_inlay_hint(&req_let, Some(&ws), &overlay_mgr).unwrap();
    assert!(res_let.is_array());

    // Inlay hints with `let mut` and range filtering (lines 46, 52 in hints.rs)
    let code_with_mut = "fn test() {\n   let mut val = 100;\n}\n";
    overlay_mgr.open_document(&uri, file_path.to_str().unwrap(), 2, code_with_mut.to_string());
    let req_mut = json!({
        "params": {
            "textDocument": { "uri": &uri },
            "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 20 } }
        }
    });
    let res_mut = handle_inlay_hint(&req_mut, Some(&ws), &overlay_mgr).unwrap();
    assert!(res_mut.is_array());

    let inline_vals = handle_inline_value(&hint_req, Some(&overlay_mgr));
    assert!(inline_vals.is_array());
    assert_eq!(handle_inline_completion(&hint_req, Some(&overlay_mgr)), json!({ "items": [] }));

    let _ = fs::remove_dir_all(&temp_dir);
}
