/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What is answered while the first index of a workspace is being built (issue #119): a list without an error said that there is nothing.

use super::index_failed_tests::{answers, package, publish_index, Loop};
use super::*;

const FILE_REQUESTS: [&str; 4] = ["textDocument/references", "textDocument/definition", "textDocument/rename", "textDocument/prepareCallHierarchy"];

/// A request on the function of the package at `root` that waits no time.
fn request(root: &Path, id: u64, method: &str) -> Value {
    let mut params = json!({ "minVersionTimeoutMs": 0, "query": "a", "newName": "b" });
    if method != refusal::SYMBOLS {
        params["textDocument"] = json!({ "uri": format!("file://{}", root.join("src/lib.rs").display()) });
        params["position"] = json!({ "line": 0, "character": 7 });
    }
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// `msg` once it has waited: the request, when it is answered from what there is, or the error it got.
fn after_the_wait(session: &mut Loop, msg: Value) -> Result<Value, Value> {
    let (id, mut out) = (msg["id"].clone(), Vec::new());
    assert!(session.intercept(msg, &mut out).is_none(), "it waits");
    let mut ready = session.release(&mut out);
    let goes = ready.pop().and_then(|msg| session.intercept(msg, &mut out));
    match answers(&out).into_iter().find(|answer| answer["id"] == id) {
        Some(answer) => Err(answer["error"].clone()),
        None => Ok(goes.expect("dispatched or answered")),
    }
}

#[test]
fn a_question_that_only_the_index_answers_is_refused_while_there_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    package(&root);
    let mut session = Loop::new(&root);
    session.lifecycle.reindex.mark_running(&root);
    for (id, method) in (2..).zip(FILE_REQUESTS.into_iter().chain([refusal::SYMBOLS])) {
        let error = after_the_wait(&mut session, request(&root, id, method)).expect_err(method);
        assert_eq!((&error["code"], &error["data"]["reason"], &error["data"]["root"]), (&json!(-32803), &json!("indexBuilding"), &json!(root.display().to_string())), "{method}");
        assert!(error["data"]["buildingForMs"].is_u64(), "{method}: {error}");
    }
    // These have an answer from the text too.
    for (id, method) in (20..).zip(["textDocument/hover", "textDocument/completion"]) {
        assert!(after_the_wait(&mut session, request(&root, id, method)).is_ok(), "{method}");
    }

    // Another workspace of the session has an index: a search in all of them has something to say.
    let other = root.join("other");
    package(&other);
    publish_index(&other);
    assert!(session.mr.add_root(other));
    assert!(session.intercept(request(&root, 30, refusal::SYMBOLS), &mut Vec::new()).is_some());
    assert!(after_the_wait(&mut session, request(&root, 31, FILE_REQUESTS[0])).is_err());
    // The index comes.
    publish_index(&root);
    session.lifecycle.reindex.mark_ended_with(&root, ridx_format::WorkspaceIndex::open(&root).unwrap());
    assert!(session.mr.add_root(root.clone()));
    assert!(session.intercept(request(&root, 32, FILE_REQUESTS[0]), &mut Vec::new()).is_some());
}

/// A search in all workspaces is told that there is no index, like a request on a file, when none has one and none is about to get one.
#[test]
fn a_search_is_refused_after_the_first_index_failed() {
    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    let (one, two) = (root.join("one"), root.join("two"));
    package(&one);
    package(&two);
    let mut session = Loop::new(&one);
    session.lifecycle.reindex.fail_for_test(&one, "ridx index failed: no driver");
    let mut out = Vec::new();
    assert!(session.intercept(request(&one, 2, refusal::SYMBOLS), &mut out).is_none());
    assert_eq!(answers(&out)[0]["error"]["data"], json!({ "reason": "indexFailed", "root": one.display().to_string(), "error": "ridx index failed: no driver" }));

    session.lifecycle.reindex.mark_running(&two);
    let error = after_the_wait(&mut session, request(&one, 3, refusal::SYMBOLS)).expect_err("the other one is not ready");
    assert_eq!(error["data"]["reason"], "indexBuilding");
    publish_index(&two);
    session.lifecycle.reindex.mark_ended_with(&two, ridx_format::WorkspaceIndex::open(&two).unwrap());
    assert!(session.mr.add_root(two));
    assert!(session.intercept(request(&one, 4, refusal::SYMBOLS), &mut Vec::new()).is_some());
}

/// One that names the version it needs is told that no index has it, whatever it asks.
#[test]
fn a_request_for_a_version_ends_with_the_timeout_during_the_first_index() {
    let dir = tempfile::tempdir().unwrap();
    let root = ridx_format::canonicalize_best_effort(dir.path());
    package(&root);
    let mut session = Loop::new(&root);
    session.lifecycle.reindex.mark_running(&root);
    for (id, method) in (2..).zip([FILE_REQUESTS[0], "textDocument/hover"]) {
        let mut msg = request(&root, id, method);
        msg["params"]["minVersion"] = json!(3);
        let error = after_the_wait(&mut session, msg).expect_err(method);
        assert_eq!((&error["code"], &error["data"]["reason"]), (&json!(-32803), &json!("timeout")), "{method}");
        assert!(error["message"].as_str().unwrap().contains("version 3 of the document"), "{error}");
    }

    // The first index comes, of another text than the one that the request is about.
    let file = root.join("src/lib.rs").display().to_string();
    session.ov.open_document(&format!("file://{file}"), &file, 3, "pub fn typed_since() {}\n".to_string());
    let mut msg = request(&root, 5, FILE_REQUESTS[0]);
    msg["params"]["minVersion"] = json!(3);
    msg["params"]["minVersionTimeoutMs"] = json!(60_000);
    let mut out = Vec::new();
    assert!(session.intercept(msg, &mut out).is_none());
    publish_index(&root);
    session.lifecycle.reindex.mark_ended_with(&root, ridx_format::WorkspaceIndex::open(&root).unwrap());
    assert!(session.mr.add_root(root));
    let ready = session.release(&mut out).pop().expect("there is an index");
    assert!(session.intercept(ready, &mut out).is_none(), "it waits for the version");
    assert!(answers(&out).iter().all(|answer| answer["id"] != 5));
}
