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

fn query(f: &Fixture, text: &str, name: &str, method: &str) -> Value {
    let mut msg = f.at(0, text.rfind(name).unwrap() as u32);
    msg["method"] = json!(format!("textDocument/{method}"));
    let mut out = if method == "completion" { json!([]) } else { Value::Null };
    f.mr.moves.supplement(&msg, &mut out);
    out
}

#[test]
fn generated_members_point_to_repeated_arguments() {
    let mut f = Fixture::new();
    let target = r#"macro_rules! make {
    ($ty:ident,$field:ident,$($get:ident),+) => {
        pub struct $ty<T> { pub $field: T }
        impl<T> $ty<T> { $(pub fn $get(&self) -> &T { &self.$field })+ }
    };
}
make!(Record, width, first, second);"#;
    let client = "use crate::b::Record; fn f(v: &Record<u64>) { v.second(); v.width; }";
    fs::write(&f.to, target).unwrap();
    fs::write(&f.from, client).unwrap();
    f.notify();
    for name in ["Record", "second", "width"] {
        let def = query(&f, client, name, "definition");
        assert_eq!(def["range"]["start"], json!({"line":6,"character":target.lines().last().unwrap().find(name).unwrap()}), "{name}");
    }
    assert!(query(&f, client, "width", "hover")["contents"]["value"].as_str().unwrap().contains("u64"));
    let list = query(&f, client, "second", "completion");
    for expected in ["width", "first", "second"] {
        assert!(list.as_array().unwrap().iter().any(|item| item["label"] == expected), "{expected}");
    }
}

#[test]
fn generic_trait_method_needs_a_visible_trait() {
    let mut f = Fixture::new();
    fs::write(&f.to, "pub struct Holder<T>(T); pub trait Score { fn score(&self); } impl<T> Score for Holder<T> { fn score(&self) {} }").unwrap();
    for (import, visible) in [("Holder", false), ("{Holder,Score}", true), ("{Holder,Score as Other}", true)] {
        let text = format!("use crate::b::{import}; fn f(v:&Holder<i32>) {{ v.score(); }}");
        fs::write(&f.from, &text).unwrap();
        f.notify();
        assert_eq!(!query(&f, &text, "score", "definition").is_null(), visible, "{text}");
        assert_eq!(query(&f, &text, "score", "completion").as_array().unwrap().iter().any(|i| i["label"] == "score"), visible);
    }
}

#[test]
fn default_trait_method_yields_to_the_override() {
    let mut f = Fixture::new();
    let text = "use crate::b::{Item, Size}; fn go(v:&Item) { v.size(); }";
    fs::write(&f.from, text).unwrap();
    for (body, line) in [("", 1), ("fn size(&self) -> usize { 9 }", 2)] {
        fs::write(&f.to, format!("pub struct Item;\npub trait Size {{ fn size(&self) -> usize {{ 0 }} }}\nimpl Size for Item {{ {body} }}")).unwrap();
        f.notify();
        assert_eq!(query(&f, text, "size", "definition")["range"]["start"]["line"], line);
    }
}

#[test]
fn no_invented_members_from_specializations_or_disabled_macros() {
    let mut f = Fixture::new();
    fs::write(
        &f.to,
        r#"pub struct Holder<T>(T);
impl Holder<u32> { pub fn only_u32(&self) {} }
impl<T: Clone> Holder<T> { pub fn bounded(&self) {} }
macro_rules! method { ($m:ident) => { impl<T> Holder<T> { pub fn $m(&self) {} } }; }
#[cfg(any())] method!(disabled);
other::method!(unresolved);"#,
    )
    .unwrap();
    let text = "use crate::b::Holder; fn f(v:&Holder<String>) { v.only_u32(); }";
    fs::write(&f.from, text).unwrap();
    f.notify();
    assert_eq!(query(&f, text, "only_u32", "completion"), json!([]));
}

#[test]
fn template_edits_replace_literal_methods_without_duplicate_trait_items() {
    let mut f = Fixture::new();
    let client = "use crate::b::{Record,Score}; fn f(v: &Record) { v.current(); }";
    let before="pub struct Record; pub trait Score { fn score(&self); } impl Score for Record { fn score(&self){} }\nmacro_rules! methods { () => { pub fn previous(&self) {} }; }\nimpl Record { methods!(); }";
    f.publish("methods", "", before);
    fs::write(&f.to, before.replace("previous", "current")).unwrap();
    fs::write(&f.from, client).unwrap();
    f.notify();
    let mut msg = f.at(0, client.find("current").unwrap() as u32);
    msg["method"] = json!("textDocument/completion");
    let mut list = json!([{"label":"score(as Score)","kind":2},{"label":"previous","kind":2}]);
    f.mr.moves.supplement(&msg, &mut list);
    assert_eq!(list.as_array().unwrap().len(), 2, "{list}");
    assert_eq!(list[1]["label"], "current");
    assert_eq!(query(&f, client, "current", "definition")["range"]["start"], json!({"line":2,"character":14}));
}
