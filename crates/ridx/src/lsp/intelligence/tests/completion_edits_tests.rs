/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::lsp::intelligence::completion_use::in_use_item;

pub(crate) fn with_snippets(on: bool) {
    crate::lsp::intelligence::completion_call::set_client(&json!({ "capabilities": { "textDocument": { "completion": { "completionItem": { "snippetSupport": on } } } } }));
}

/// Applies the edits for the cursor at `|` of `line` (line 3 of `doc`, or of the line alone) to `items`; `doc` is
/// the file `/w/src/lib.rs`.
pub(crate) fn run(line: &str, items: Value, doc: Option<&str>) -> Vec<Value> {
    let cursor = line.find('|').unwrap();
    let text = line.replace('|', "");
    let (before, after) = text.split_at(cursor);
    let site = EditSite {
        before,
        after,
        line_0based: 3,
        line_start: doc.map_or(0, |d| d.match_indices('\n').nth(2).unwrap().0 + 1),
        col_utf16: before.encode_utf16().count() as u32,
        in_use_item: in_use_item(&text, cursor),
        above: before,
        doc_text: doc.unwrap_or(&text),
        file: Path::new("/w/src/lib.rs"),
    };
    let mut response = json!({ "isIncomplete": false, "items": items });
    apply(&mut response, &site);
    response["items"].as_array().unwrap().clone()
}

/// The line `line` becomes once `item`'s edits are applied (all edits sit on that line). As in an editor, each new line of
/// a snippet starts like the line it is written on.
pub(crate) fn accept(line: &str, item: &Value) -> String {
    let text: Vec<u16> = line.replace('|', "").encode_utf16().collect();
    let new_line = if item["insertTextFormat"] == 2 { format!("\n{}", indent_at(line, 0)) } else { "\n".to_string() };
    let mut edits: Vec<&Value> = vec![&item["textEdit"]];
    edits.extend(item["additionalTextEdits"].as_array().into_iter().flatten().filter(|e| e["range"]["start"]["line"] == 3));
    edits.sort_by_key(|e| std::cmp::Reverse(e["range"]["start"]["character"].as_u64().unwrap()));
    let mut out = text;
    for e in edits {
        let (s, t) = (e["range"]["start"]["character"].as_u64().unwrap() as usize, e["range"]["end"]["character"].as_u64().unwrap() as usize);
        let new: Vec<u16> = e["newText"].as_str().unwrap().replace('\n', &new_line).encode_utf16().collect();
        out.splice(s..t, new);
    }
    String::from_utf16(&out).unwrap()
}

#[test]
fn test_methods_insert_calls() {
    with_snippets(true);
    let items = run(
        "    s.as_r|",
        json!([
            { "label": "as_ref", "kind": 2, "detail": "for<'a> fn(&'a Self) -> &'a T", "filterText": "as_ref", "insertText": "as_ref", "labelDetails": { "detail": "(as AsRef)" } },
            { "label": "push_str", "kind": 2, "detail": "fn(&mut self, &str)" },
            { "label": "len", "kind": 2, "detail": "fn(&self) -> usize" },
            { "label": "and_then", "kind": 2, "detail": "fn(self, F) -> std::result::Result<U, E> (in core::result::Result::<T, E>::and_then)" },
            { "label": "capacity", "kind": 5, "detail": "usize" },
        ]),
        None,
    );
    assert_eq!(items[0]["textEdit"]["newText"], "as_ref()$0");
    assert_eq!(items[0]["insertTextFormat"], 2);
    assert!(items[0].get("insertText").is_none());
    assert_eq!(accept("    s.as_r|", &items[0]), "    s.as_ref()$0");
    assert_eq!(items[1]["textEdit"]["newText"], "push_str($0)");
    assert_eq!(items[2]["textEdit"]["newText"], "len()$0");
    assert_eq!(items[3]["textEdit"]["newText"], "and_then($0)");
    assert!(items[4].get("textEdit").is_none(), "a field is not called");
}

#[test]
fn test_function_paths_count_every_parameter() {
    with_snippets(true);
    let items = run(
        "    let p = Builder::ne|",
        json!([
            { "label": "new", "kind": 3, "detail": "pub fn new() -> Self" },
            { "label": "with", "kind": 2, "detail": "pub fn with(&self, n: usize) -> Self" },
            { "label": "from_iter", "kind": 3, "detail": "fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self" },
        ]),
        None,
    );
    assert_eq!(items[0]["textEdit"]["newText"], "new()$0");
    assert_eq!(items[1]["textEdit"]["newText"], "with($0)", "`Type::method` passes the receiver as an argument");
    assert_eq!(items[2]["textEdit"]["newText"], "from_iter($0)");
}

#[test]
fn test_no_parentheses_where_a_call_follows_or_in_use_items() {
    with_snippets(true);
    let items = run("    v.pu|(x)", json!([{ "label": "push", "kind": 2, "detail": "fn(&mut self, T)" }]), None);
    assert!(items[0].get("textEdit").is_none());
    let items = run("use crate::util::lo|", json!([{ "label": "load", "kind": 3, "detail": "pub fn load() -> u8" }]), None);
    assert!(items[0].get("textEdit").is_none());
    assert!(in_use_item("fn a() {}\npub(crate) use std::{\n    fs::read, io::", 41));
    assert!(!in_use_item("fn a() {\n    let x = 1;\n    re", 30));
}

#[test]
fn a_use_item_is_known_wherever_it_stands() {
    let inside = |text: &str| in_use_item(&crate::lsp::editing::action_parse::mask_comments_and_strings(&text.replace('|', "")), text.find('|').unwrap());
    // The first item of a block or of a module, and after another one on its line.
    assert!(inside("mod tests {\n    use super::lo|ad;\n}"));
    assert!(inside("fn f() {\n    if a {\n    } else {\n        use std::i|o::BufRead;\n    }\n}"));
    assert!(inside("mod a { use std::f|s; }"));
    assert!(inside("fn f() {}\n#[cfg(test)]\npub(in crate::a) use std::f|s;"));
    // Inside its groups, after a group that ended, and around a comment.
    assert!(inside("use std::{\n    fs::{self, File},\n    io::{Read, Wr|ite},\n};"));
    assert!(inside("use std::{\n    // The files; (all of them).\n    fs::{File, r#mod},\n    i|o,\n};"));
    assert!(inside("use std::{\n    /* The files; /* (all of them)\n    */ and more. */ fs::{File, r#mod},\n    i|o,\n};"));
    // Past its end, in a body, and where the word is something else.
    assert!(!inside("use std::fs;\nlo|ad();"));
    assert!(!inside("use std::fs;\nfn f() {\n    lo|ad"));
    assert!(!inside("// use it\nfn f() {\n    lo|ad"));
    assert!(!inside("fn f<'a>(x: &'a u8) -> impl Sized + use<'a> {\n    lo|ad"));
    assert!(!inside("fn f() {\n    // We use std::f|s\n"));
    assert!(!inside("struct S {\n    reuse: u8,\n    in_use: a::B|,\n"));
}

#[test]
fn test_without_snippet_support_calls_get_no_parentheses() {
    with_snippets(false);
    let items = run("    s.l|", json!([{ "label": "len", "kind": 2, "detail": "fn(&self) -> usize" }, { "label": "push", "kind": 2, "detail": "fn(&mut self, T)" }]), None);
    assert!(items.iter().all(|it| it.get("textEdit").is_none() && it.get("insertTextFormat").is_none()), "{items:?}");
    with_snippets(true);
}

#[test]
fn test_postfix_snippets_rewrite_the_receiver() {
    with_snippets(true);
    let line = "    let r = conf.symbol.replace(\"-\", \"\").db|";
    let items = run(
        line,
        json!([
            { "label": "dbg", "kind": 15, "detail": "dbg!(expr)" },
            { "label": "ok", "kind": 15, "detail": "Ok(expr)" },
            { "label": "ref", "kind": 15, "detail": "&expr" },
        ]),
        None,
    );
    assert_eq!(accept(line, &items[0]), "    let r = dbg!(conf.symbol.replace(\"-\", \"\"))");
    assert_eq!(accept(line, &items[1]), "    let r = Ok(conf.symbol.replace(\"-\", \"\"))");
    assert_eq!(accept(line, &items[2]), "    let r = &conf.symbol.replace(\"-\", \"\")");
}

#[test]
fn test_postfix_blocks_and_bindings() {
    with_snippets(true);
    let line = "        opt.if|";
    let items = run(
        line,
        json!([
            { "label": "ifl", "kind": 15, "detail": "if let Some {}" },
            { "label": "let", "kind": 15, "detail": "let" },
            { "label": "match", "kind": 15, "detail": "match expr {}" },
        ]),
        None,
    );
    assert_eq!(accept(line, &items[0]), "        if let Some(${1:_}) = opt {\n            $0\n        }");
    assert_eq!(accept(line, &items[1]), "        let $1 = opt;$0");
    assert_eq!(accept(line, &items[2]), "        match opt {\n            ${1:_} => {$0}\n        }");
    with_snippets(false);
    let items = run(line, json!([{ "label": "ifl", "kind": 15, "detail": "if let Ok {}" }]), None);
    assert_eq!(accept(line, &items[0]), "        if let Ok(_) = opt {\n            \n        }");
    with_snippets(true);
}

#[test]
fn test_arc_postfix_imports_arc() {
    with_snippets(true);
    let doc = "use std::fmt;\n\nfn f() {\n    state.ar\n}\n";
    let items = run("    state.ar|", json!([{ "label": "arc", "kind": 15, "detail": "Arc::new(expr)" }]), Some(doc));
    assert_eq!(accept("    state.ar|", &items[0]), "    Arc::new(state)");
    let edits = items[0]["additionalTextEdits"].as_array().unwrap();
    assert!(edits.iter().any(|e| e["newText"] == "use std::sync::Arc;\n"), "{edits:?}");
}

#[test]
fn test_receiver_takes_a_struct_literal_with_its_path() {
    with_snippets(true);
    let line = "    let one = One { x: 1 }.unsafe|";
    let items = run(line, json!([{ "label": "unsafe", "kind": 15, "detail": "unsafe {expr}" }]), None);
    // The snippet escapes the receiver's `}`.
    assert_eq!(accept(line, &items[0]), "    let one = unsafe { One { x: 1 \\} }");
    let line = "    let one = tools::One { x: 1 }.dbg|";
    let items = run(line, json!([{ "label": "dbg", "kind": 15, "detail": "dbg!(expr)" }]), None);
    assert_eq!(accept(line, &items[0]), "    let one = dbg!(tools::One { x: 1 \\})");
    // A parenthesized literal is its own receiver.
    let line = "    let one = (One { x: 1 }).dbg|";
    let items = run(line, json!([{ "label": "dbg", "kind": 15, "detail": "dbg!(expr)" }]), None);
    assert_eq!(accept(line, &items[0]), "    let one = dbg!((One { x: 1 \\}))");
}

/// What accepting the postfix snippet `name` at `¦` makes of a function's body, for a client with snippets and for one
/// without: `#` stands for a tab stop without a text. `-` where it is not offered.
fn postfix(name: &str, detail: &str, body: &str) -> [String; 2] {
    let text = format!("fn f() {{\n    {body}\n}}\n");
    let cursor = text.find('¦').unwrap();
    let text = text.replace('¦', "");
    let line_start = text[..cursor].rfind('\n').unwrap() + 1;
    let line_end = cursor + text[cursor..].find('\n').unwrap();
    [true, false].map(|snippets| {
        with_snippets(snippets);
        let site = EditSite {
            before: &text[line_start..cursor],
            after: &text[cursor..line_end],
            line_0based: text[..cursor].matches('\n').count() as u32,
            line_start,
            col_utf16: text[line_start..cursor].encode_utf16().count() as u32,
            in_use_item: false,
            above: &text[..cursor],
            doc_text: &text,
            file: Path::new("/w/src/lib.rs"),
        };
        // An item for a client without label details.
        let mut items = json!([{ "label": format!("{name}(use x)"), "insertText": name, "kind": 15, "detail": detail }]);
        apply(&mut items, &site);
        with_snippets(true);
        let Some(item) = items.get(0) else { return "-".to_string() };
        let byte = |at: &Value| crate::lsp::navigation::syntactic::byte_offset(&text, at["line"].as_u64().unwrap() as u32, at["character"].as_u64().unwrap() as u32).unwrap();
        let place = |edit: &Value| byte(&edit["range"]["start"])..byte(&edit["range"]["end"]);
        let word = place(&item["textEdit"]);
        let mut before = text[..word.start].to_string();
        for removed in item["additionalTextEdits"].as_array().unwrap().iter().filter(|e| e["newText"] == "").rev() {
            before.replace_range(place(removed), "");
        }
        let mut new = item["textEdit"]["newText"].as_str().unwrap().to_string();
        if snippets {
            let new_line = format!("\n{}", indent_at(&before, before.len()));
            new = new.replace('\n', &new_line).replace("\\}", "}").replace("${1:_}", "_").replace("$0", "#").replace("$1", "#");
        }
        let out = format!("{before}{new}{}", &text[word.end..]);
        out.strip_prefix("fn f() {\n    ").and_then(|t| t.strip_suffix("\n}\n")).unwrap().to_string()
    })
}

/// The same for both clients.
fn dbg(body: &str) -> String {
    let [with, without] = postfix("dbg", "dbg!(expr)", body);
    assert_eq!(with, without);
    with
}

#[test]
fn a_snippet_takes_all_of_its_receiver() {
    assert_eq!(dbg("let a = tools::One { x: 1 }.dbg¦;"), "let a = dbg!(tools::One { x: 1 });");
    assert_eq!(dbg("match value { 0 => 1, _ => 2 }.dbg¦"), "dbg!(match value { 0 => 1, _ => 2 })");
    assert_eq!(dbg("let a = &unsafe { *p }.db¦;"), "let a = dbg!(&unsafe { *p });");
    assert_eq!(dbg("println!(\"{:?}\", vec![One { x: 1 }.¦, One { x: 2 }]);"), "println!(\"{:?}\", vec![dbg!(One { x: 1 }), One { x: 2 }]);");
    assert_eq!(dbg("0..dbg¦"), "-");
}

#[test]
fn a_receiver_of_several_lines_keeps_its_lines() {
    let chain = "opt\n        .map(|v| {\n            v + 1\n        })";
    assert_eq!(dbg(&format!("let a = {chain}\n        .dbg¦;")), format!("let a = dbg!({chain});"));
    let if_let = postfix("ifl", "if let Some {}", "opt\n        .take()\n        .ifl¦");
    assert_eq!(if_let, ["if let Some(_) = opt\n        .take() {\n        #\n    }", "if let Some(_) = opt\n        .take() {\n        \n    }"]);
    // A comment before the dot stays, and the snippet goes behind it.
    assert_eq!(dbg("let a = &opt // why\n        .dbg¦;"), "let a = // why\n        dbg!(&opt);");
    // An editor would indent the second line of a string.
    assert_eq!(dbg("let a = \"one\ntwo\".dbg¦;"), "-");
    assert_eq!(dbg("let a = \"one\n    two\".dbg¦;"), "let a = dbg!(\"one\n    two\");");
}

#[test]
fn a_snippet_goes_where_it_can_stand() {
    let snippet = |name: &str, detail: &str, body: &str| postfix(name, detail, body)[0].clone();
    // Before the `&` or behind it.
    assert_eq!(snippet("refm", "&mut expr", "f(&opt.refm¦)"), "f(&&mut opt)");
    assert_eq!(snippet("drop", "drop(expr)", "f(!opt.drop¦)"), "f(!drop(opt))");
    assert_eq!(snippet("unsafe", "unsafe { expr }", "f(-n.unsafe¦)"), "f(-unsafe { n })");
    // A literal needs parentheses before a block, and so does a block before the `else` of a `let`.
    assert_eq!(snippet("match", "match expr {}", "One { x: 1 }.match¦"), "match (One { x: 1 }) {\n        _ => {#}\n    }");
    assert_eq!(snippet("while", "while expr {}", "One { x: 1 }.is_all().while¦"), "while (One { x: 1 }.is_all()) {\n        #\n    }");
    assert_eq!(snippet("lete", "let Some else {}", "unsafe { *p }.lete¦"), "let Some(_) = (unsafe { *p }) else {\n        #\n    };");
    // A `let` needs a block where only an expression can stand.
    assert_eq!(snippet("let", "let", "f(|v| v.let¦)"), "f(|v| {\n        let # = v;\n        #\n    })");
    assert_eq!(
        snippet("letm", "let mut", "match o {\n        Some(v) => &v.letm¦,\n    }"),
        "match o {\n        Some(v) => {\n            let mut # = &v;\n            #\n        },\n    }"
    );
    assert_eq!(snippet("let", "let", "v.let¦"), "let # = v;#");
}

#[test]
fn a_client_is_told_how_to_indent_the_lines() {
    let modes = |snippets: bool, known: Value| {
        let item = json!({ "snippetSupport": snippets, "insertTextModeSupport": { "valueSet": known } });
        crate::lsp::intelligence::completion_call::set_client(&json!({ "capabilities": { "textDocument": { "completion": { "completionItem": item } } } }));
        let items = json!([
            { "label": "match", "kind": 15, "detail": "match expr {}" },
            { "label": "dbg", "kind": 15, "detail": "dbg!(expr)" },
        ]);
        let items = run("    opt.|", items, None);
        with_snippets(true);
        [items[0]["insertTextMode"].clone(), items[1]["insertTextMode"].clone()]
    };
    assert_eq!(modes(true, json!([1, 2])), [json!(2), Value::Null]);
    assert_eq!(modes(false, json!([1, 2])), [json!(1), Value::Null]);
    assert_eq!(modes(true, json!([1])), [Value::Null, Value::Null]);
}
