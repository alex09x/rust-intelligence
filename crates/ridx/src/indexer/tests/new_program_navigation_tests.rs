/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Navigation before another compiler run.
use super::{kept_settings_tests::Sample, lock_indexer_test, lsp_server::place};
use crate::lsp::protocol::path_to_uri;
use serde_json::{json, Value};

const PACKAGE: &str = "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n";
const HELPER: &str = "pub fn helper() -> u32 {\n    1\n}\n";
const TEST: &str = "mod common;\n\nfn setup()->u32{\n    4\n}\n\n#[test]\nfn test_d(){\n    assert!(common::helper() > 0);\n}\n";

fn uri(s: &Sample, file: &str) -> String {
    path_to_uri(s.root.join(file).to_str().unwrap())
}
fn ask(s: &mut Sample, file: &str, mark: &str, method: &str) -> Value {
    let (line, character) = place(&s.text_of(file), mark);
    let path = uri(s, file);
    s.server.send(json!({"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":path},"position":{"line":line,"character":character},"context":{"includeDeclaration":true}}}))["result"].clone()
}

#[test]
fn an_edited_declaration_from_a_closed_or_open_caller() {
    let _lock = lock_indexer_test();
    let lib = "mod parts;\n\npub fn all() -> u32 {\n    parts::helper()\n}\n";
    let Some(mut s) = Sample::of("ridx_changed_decl", &[("Cargo.toml", PACKAGE), ("src/lib.rs", lib), ("src/parts.rs", HELPER)]) else { return };
    s.edit("src/parts.rs", HELPER.replace("-> ", "->   "));
    for edit in [None, Some(lib.to_owned()), Some(format!("// new\n{lib}"))] {
        if let Some(text) = edit {
            s.edit("src/lib.rs", text);
        }
        let result = ask(&mut s, "src/lib.rs", "parts::|helper", "definition");
        let first = result.get(0).unwrap_or(&result);
        assert_eq!(first["uri"], uri(&s, "src/parts.rs"), "{result}");
        assert_eq!(first["range"]["start"], json!({"line":0,"character":7}));
    }
}

fn verify(s: &mut Sample, root: &str, shared: &str, mark: &str, line: u32) {
    let file = uri(s, root);
    let def = ask(s, root, mark, "definition");
    let first = def.get(0).unwrap_or(&def);
    assert_eq!(first["uri"], uri(s, shared), "{def}");
    assert_eq!(first["range"]["start"], json!({"line":0,"character":7}));
    let mut places = vec![(shared, "fn |helper")];
    places.push((root, mark));
    if root.starts_with("tests/") {
        places.push(("tests/a.rs", "common::|helper"));
    }
    for (at, m) in places {
        let refs = ask(s, at, m, "references");
        assert_eq!(refs.as_array().into_iter().flatten().filter(|r| r["uri"] == file && r["range"]["start"]["line"] == line).count(), 1, "{refs}");
    }
    let prepared = ask(s, root, mark, "prepareCallHierarchy");
    let item = &prepared[0];
    assert_eq!(item["uri"], uri(s, shared), "{prepared}");
    let incoming = s.server.send(json!({"method":"callHierarchy/incomingCalls","params":{"item":item}}));
    assert!(
        incoming["result"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| c["from"]["uri"] == file && c["fromRanges"].as_array().into_iter().flatten().any(|r| r["start"]["line"] == line)),
        "{incoming}"
    );
}

#[test]
fn new_integration_test_on_disk() {
    let _lock = lock_indexer_test();
    let Some(mut s) =
        Sample::of("ridx_new_test", &[("Cargo.toml", PACKAGE), ("src/lib.rs", "pub fn f(){}"), ("tests/a.rs", TEST), ("tests/b.rs", TEST), ("tests/common/mod.rs", HELPER)])
    else {
        return;
    };
    let root = "tests/d.rs";
    std::fs::write(s.root.join(root), TEST).unwrap();
    let path = uri(&s, root);
    s.server.notify(json!({"method":"workspace/didChangeWatchedFiles","params":{"changes":[{"uri":path,"type":1}]}}));
    verify(&mut s, root, "tests/common/mod.rs", "common::|helper", 8);
    let (line, character) = place(TEST, "common::|helper");
    let refs = s.server.send(
        json!({"method":"textDocument/references","params":{"textDocument":{"uri":path},"position":{"line":line,"character":character},"context":{"includeDeclaration":false}}}),
    );
    for from in ["tests/a.rs", "tests/b.rs", root] {
        assert!(refs["result"].as_array().into_iter().flatten().any(|r| r["uri"] == uri(&s, from)), "{refs}");
    }
    let more = format!("{TEST}\nfn callback(){{let _p = common::helper;}}\nmod inner {{ mod common {{pub fn helper(){{}}}} fn g(){{common::helper();}} }}\n");
    s.edit(root, more);
    let value = ask(&mut s, root, "_p = common::|helper", "definition");
    let refs = ask(&mut s, "tests/common/mod.rs", "fn |helper", "references");
    let lines: Vec<_> = refs.as_array().into_iter().flatten().filter(|r| r["uri"] == path).map(|r| r["range"]["start"]["line"].as_u64().unwrap()).collect();
    assert!(lines.contains(&8) && lines.contains(&11) && !lines.contains(&12), "{refs}");
    assert_eq!(value.get(0).unwrap_or(&value)["uri"], uri(&s, "tests/common/mod.rs"));
}

#[test]
fn new_binary_only_in_the_editor() {
    let _lock = lock_indexer_test();
    let Some(mut s) = Sample::of("ridx_new_binary", &[("Cargo.toml", PACKAGE), ("src/lib.rs", "pub fn f(){}"), ("src/shared.rs", HELPER)]) else { return };
    s.edit("src/main.rs", "mod shared;\nfn main(){shared::helper();}".to_string());
    verify(&mut s, "src/main.rs", "src/shared.rs", "shared::|helper", 1);
    s.edit("src/main.rs", "mod shared;\nfn main(){crate::shared::helper();\nself::shared::helper();}".to_string());
    verify(&mut s, "src/main.rs", "src/shared.rs", "crate::shared::|helper", 1);
    verify(&mut s, "src/main.rs", "src/shared.rs", "self::shared::|helper", 2);
}

#[test]
#[cfg(unix)]
fn edited_link_uses_the_open_path() {
    let _lock = lock_indexer_test();
    let Some(mut s) = Sample::of("ridx_linked_def", &[("Cargo.toml", PACKAGE), ("src/lib.rs", "pub mod parts;\npub fn f(){parts::helper();}"), ("src/parts.rs", HELPER)]) else {
        return;
    };
    let alias = "src/alias.rs";
    std::os::unix::fs::symlink(s.root.join("src/parts.rs"), s.root.join(alias)).unwrap();
    s.edit(alias, format!("// before\n\n{HELPER}"));
    let result = ask(&mut s, "src/lib.rs", "parts::|helper", "definition");
    let first = result.get(0).unwrap_or(&result);
    assert_eq!(first["range"]["start"]["line"], 2);
    assert_eq!(first["uri"], uri(&s, alias));
}
