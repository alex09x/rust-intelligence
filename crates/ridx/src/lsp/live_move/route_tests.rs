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

const TYPES: &str = "pub struct Node { pub value: u64 }\nimpl Node { pub fn score(&self) -> u64 { self.value } }\npub struct Holder { pub inner: Node }\nimpl Holder { pub fn get(&self) -> &Node { &self.inner } }";

fn definition(f: &mut Fixture, text: &str) -> Value {
    fs::write(&f.from, text).unwrap();
    f.notify();
    let mut result = Value::Null;
    f.mr.moves.supplement(&f.at(0, text.rfind("score").unwrap() as u32), &mut result);
    result
}

#[test]
fn unlinked_module_disappears_and_can_be_restored() {
    let mut f = Fixture::new();
    let extra = f.root.join("src/extra.rs");
    let root = f.root.join("src/lib.rs");
    let text = "use crate::extra::Node; fn f(v:&Node) { v.score(); }";
    fs::write(&extra, TYPES).unwrap();
    fs::write(&f.from, text).unwrap();
    f.mr.moves.disk_changed(&f.from, 0);
    f.mr.moves.disk_changed(&extra, 0);
    for linked in [true, false, true] {
        let body = if linked { "pub mod a; pub mod extra;" } else { "pub mod a;" };
        fs::write(&root, body).unwrap();
        f.mr.moves.disk_changed(&root, normalized_source_hash(body.as_bytes()));
        f.mr.prepare_moves(&f.ov);
        let mut answer = Value::Null;
        f.mr.moves.supplement(&f.at(0, text.find("score").unwrap() as u32), &mut answer);
        assert_eq!(!answer.is_null(), linked);
    }
}

#[test]
fn editing_only_the_consumer_follows_an_indexed_glob_target() {
    let mut f = Fixture::new();
    f.publish("same_lib", "", TYPES);
    fs::write(&f.to, TYPES).unwrap();
    let source = "use crate::b::*; fn f(v:&Holder){ v.get().score(); }";
    let file = f.from.to_str().unwrap();
    let uri = path_to_uri(file);
    f.ov.open_or_update(&uri, file, 1, source.into());
    f.mr.moves.observe(&json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri}}}));
    f.mr.prepare_moves(&f.ov);
    let mut out = Value::Null;
    f.mr.moves.supplement(&f.at(0, source.find("score").unwrap() as u32), &mut out);
    assert_eq!(out["range"]["start"]["line"], 1);
    assert_eq!(out["uri"], path_to_uri(f.to.to_str().unwrap()));
}

#[test]
fn qualified_parameter_types_and_relative_imports() {
    let mut f = Fixture::new();
    fs::write(&f.to, TYPES).unwrap();
    for text in ["fn f(v:&crate::b::Node){ v.score(); }", "use super::b::Node; fn f(v:&Node){ v.score(); }"] {
        assert_eq!(definition(&mut f, text)["range"]["start"]["line"], 1, "{text}");
    }
    assert!(definition(&mut f, "fn f(v:&other::b::Node){ v.score(); }").is_null());
}

#[test]
fn follow_fields_and_return_types_through_local_bindings() {
    let mut f = Fixture::new();
    fs::write(&f.to, TYPES).unwrap();
    for code in ["v.inner.score()", "v.get().score()", "let child = v.get(); child.score()", "let a=v; let b=&a.inner; b.score()"] {
        let text = format!("use crate::b::Holder; fn f(v:&Holder) {{ {code}; }}");
        assert_eq!(definition(&mut f, &text)["range"]["start"]["line"], 1, "{code}");
    }
    for code in ["v.missing().score()", "let a=unknown(); a.score()", "v.score()"] {
        let text = format!("use crate::b::Holder; fn f(v:&Holder) {{ {code}; }}");
        assert!(definition(&mut f, &text).is_null(), "{code}");
    }
}

#[test]
fn follow_a_public_alias_and_reject_private_or_cyclic_exports() {
    let mut f = Fixture::new();
    fs::write(&f.to, TYPES).unwrap();
    let root = f.root.join("src/lib.rs");
    let uri = path_to_uri(root.to_str().unwrap());
    for (export, visible) in [("pub use crate::b::Node as Alias;", true), ("use crate::b::Node as Alias;", false), ("pub use crate::Alias;", false)] {
        fs::write(&root, format!("pub mod a; pub mod b; {export}")).unwrap();
        f.mr.moves.observe(&json!({"method":"workspace/didChangeWatchedFiles","params":{"changes":[{"uri":uri,"type":2}]}}));
        let result = definition(&mut f, "use crate::Alias; fn run(v: &Alias) { v.score(); }");
        assert_eq!(!result.is_null(), visible, "{export}");
    }
}

#[test]
fn glob_import_must_resolve_to_one_visible_type() {
    let mut f = Fixture::new();
    fs::write(&f.to, TYPES).unwrap();
    let hit = definition(&mut f, "use crate::b::*; fn f(v:&Node) { v.score(); }");
    assert_eq!(hit["range"]["start"]["line"], 1);
    let other = f.root.join("src/c.rs");
    fs::write(f.root.join("src/lib.rs"), "pub mod a; pub mod b; pub mod c;").unwrap();
    fs::write(&other, "pub struct Node;").unwrap();
    f.mr.moves.disk_changed(&other, 0);
    let miss = definition(&mut f, "use crate::b::*; use crate::c::*; fn f(v:&Node) { v.score(); }");
    assert!(miss.is_null());
    let hit = definition(&mut f, "use crate::b::Node; use crate::c::*; fn f(v:&Node) { v.score(); }");
    assert_eq!(hit["range"]["start"]["line"], 1);
}
