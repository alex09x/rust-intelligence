/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

fn scenario() -> Fixture {
    let mut f = Fixture::new();
    f.publish("method", "", "pub struct Item; impl Item { pub fn run(&self) {} }");
    fs::write(&f.to, "pub struct Item; impl Item { pub fn run(&self, scale: usize) {} pub fn fresh(&self) {} }").unwrap();
    f
}

fn completion(f: &Fixture, text: &str, mut list: Value) -> Value {
    let mut msg = f.at(0, (text.rfind('.').unwrap() + 1) as u32);
    msg["method"] = json!("textDocument/completion");
    f.mr.moves.supplement(&msg, &mut list);
    list
}

#[test]
fn signature_replaces_stale_completion_and_keeps_metadata() {
    let mut f = scenario();
    let text = "use crate::b::Item; fn f(v:&Item) { v.run(2); }";
    fs::write(&f.from, text).unwrap();
    f.notify();
    let list = completion(&f, text, json!([{"label":"run","kind":2,"detail":"fn(&self)","sortText":"5"}]));
    assert!(list[0]["detail"].as_str().unwrap().contains("scale: usize"));
    assert_eq!(list[0]["sortText"], "5");
}

#[test]
fn an_impl_of_a_type_with_a_parameter_written_raw_has_its_methods() {
    let mut f = scenario();
    fs::write(&f.to, "pub struct Item<T>(T); impl<r#T> Item<r#T> { pub fn fresh(&self) {} }").unwrap();
    let text = "use crate::b::Item; fn f(v:&Item<u8>) { v.fresh(); }";
    fs::write(&f.from, text).unwrap();
    f.notify();
    let mut value = Value::Null;
    f.mr.moves.supplement(&f.at(0, text.find("fresh").unwrap() as u32), &mut value);
    assert!(!value.is_null());
}

#[test]
fn inferred_receiver_follows_aliases_but_not_shadowing() {
    let mut f = scenario();
    for (stmt, found) in [("let a=v; let w=a;", true), ("let w=v; let w=other();", false), ("let w=unknown;", false), ("let w=v; { let w=other(); }", true)] {
        let text = format!("use crate::b::Item; fn f(v:&Item) {{ {stmt} w.fresh(); }}");
        fs::write(&f.from, &text).unwrap();
        f.notify();
        let mut value = Value::Null;
        f.mr.moves.supplement(&f.at(0, text.find("fresh").unwrap() as u32), &mut value);
        assert_eq!(!value.is_null(), found, "{text}");
    }
}

#[test]
fn nested_calls_keep_the_outer_argument_and_bound_recursion() {
    let mut f = scenario();
    let target = r#"pub struct Item;
macro_rules! inner { ($m:ident) => { impl Item { pub fn $m(&self) {} } }; }
macro_rules! outer { ($name:ident) => { inner!($name); }; }
macro_rules! again { () => { again!(); }; }
again!();
outer!(fresh);"#;
    let text = "use crate::b::Item; fn f(v:&Item) { v.fresh(); }";
    fs::write(&f.to, target).unwrap();
    fs::write(&f.from, text).unwrap();
    f.notify();
    let mut def = Value::Null;
    f.mr.moves.supplement(&f.at(0, text.find("fresh").unwrap() as u32), &mut def);
    assert_eq!(def["range"]["start"], json!({"line":5,"character":7}));
}

#[test]
fn find_closed_intermediate_module_of_an_edited_export() {
    let mut f = Fixture::new();
    let module = "pub struct Item; impl Item { methods!(); }";
    f.publish("macro_source", "", module);
    fs::write(&f.to, module).unwrap();
    fs::write(&f.from, "#[macro_export] macro_rules! methods { () => { pub fn bonus(&self) {} }; }").unwrap();
    let client = f.root.join("src/lib.rs");
    let uri = path_to_uri(client.to_str().unwrap());
    f.ov.open_or_update(&uri, client.to_str().unwrap(), 1, "pub mod a; pub mod b; use crate::b::Item; fn f(v:&Item){ v.bonus(); }".into());
    f.mr.moves.observe(&json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri}}}));
    f.notify();
    assert!(f.mr.moves.clients.contains_key(&f.to));
    assert!(f.ov.get(f.to.to_str().unwrap()).is_none());
}

#[test]
fn large_event_batches_preserve_active_sources() {
    let mut f = scenario();
    let text = "use crate::b::Item; fn f(v:&Item) { v.fresh(); }";
    fs::write(&f.from, text).unwrap();
    f.notify();
    for i in 0..160 {
        let path = f.root.join(format!("src/other{i}.rs"));
        let file = path.to_str().unwrap();
        let uri = path_to_uri(file);
        f.ov.open_or_update(&uri, file, 1, "pub struct Extra;".into());
        f.mr.moves.observe(&json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri}}}));
    }
    for _ in 0..3 {
        f.mr.prepare_moves(&f.ov);
        assert!(completion(&f, text, json!([])).as_array().unwrap().iter().any(|v| v["label"] == "fresh"));
    }
}
