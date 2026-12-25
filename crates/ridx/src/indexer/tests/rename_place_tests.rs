/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A rename gives the same edits from each place of a name: of a field, a variable, a type parameter, a lifetime and a label.

use super::edited_questions_tests::{Edited, BROKEN};
use super::lock_indexer_test;
use serde_json::json;

/// The places to ask at are behind a `|`. All of them give the new name to what the last text has it for.
const CASES: [(&str, &str, &str); 11] = [
    // A field, wherever its name stands for the value too, and no argument that is called like it.
    (
        "pub struct Config {\n    pub |size: u8,\n    pub depth: u8,\n}\npub fn small(size: u8) -> Config {\n    build(\n        size,\n        1)\n}\npub fn build(size: u8, depth: u8) -> Config {\n    let all = vec![Config { size, depth }];\n    let Config { ref size, .. } = all[0];\n    let size = *size + all[0].|size;\n    Config {\n        depth,\n        size, // Of it.\n    }\n}\n",
        "width",
        "pub struct Config {\n    pub width: u8,\n    pub depth: u8,\n}\npub fn small(size: u8) -> Config {\n    build(\n        size,\n        1)\n}\npub fn build(size: u8, depth: u8) -> Config {\n    let all = vec![Config { width: size, depth }];\n    let Config { width: ref size, .. } = all[0];\n    let size = *size + all[0].width;\n    Config {\n        depth,\n        width: size, // Of it.\n    }\n}\n",
    ),
    (
        "pub struct Config {\n    pub size: u8,\n}\npub fn made(|size: u8) -> Config {\n    let _ = vec![Config { |size }];\n    Config {\n        |size,\n    }\n}\n",
        "width",
        "pub struct Config {\n    pub size: u8,\n}\npub fn made(width: u8) -> Config {\n    let _ = vec![Config { size: width }];\n    Config {\n        size: width,\n    }\n}\n",
    ),
    (
        "pub struct Config {\n    pub size: u8,\n}\npub fn grown(mut config: Config) {\n    let Config { ref mut |size } = config;\n    *|size += 1;\n}\n",
        "width",
        "pub struct Config {\n    pub size: u8,\n}\npub fn grown(mut config: Config) {\n    let Config { size: ref mut width } = config;\n    *width += 1;\n}\n",
    ),
    // A type parameter of one `impl` of two.
    (
        "pub struct Pair<K> {\n    pub key: K,\n}\nimpl<|K> Pair<|K> {\n    pub fn key(&self) -> &|K {\n        &self.key\n    }\n}\nimpl<K: Clone> Pair<K> {\n    pub fn copied(&self) -> K {\n        self.key.clone()\n    }\n}\n",
        "Key",
        "pub struct Pair<K> {\n    pub key: K,\n}\nimpl<Key> Pair<Key> {\n    pub fn key(&self) -> &Key {\n        &self.key\n    }\n}\nimpl<K: Clone> Pair<K> {\n    pub fn copied(&self) -> K {\n        self.key.clone()\n    }\n}\n",
    ),
    (
        "pub fn filled<const |N: usize>() -> [u8; |N] {\n    println!(\"{|N} {:0|N$} {{N}}\", 1);\n    [1; |N]\n}\n",
        "LEN",
        "pub fn filled<const LEN: usize>() -> [u8; LEN] {\n    println!(\"{LEN} {:0LEN$} {{N}}\", 1);\n    [1; LEN]\n}\n",
    ),
    // A lifetime of the `impl`, and a label that is called like it.
    (
        "pub struct View<'a> {\n    text: &'a str,\n}\nimpl<|'a> View<|'a> {\n    pub fn text(&self) -> &|'a str {\n        'a: loop {\n            break 'a;\n        }\n        self.text\n    }\n}\n",
        "'of",
        "pub struct View<'a> {\n    text: &'a str,\n}\nimpl<'of> View<'of> {\n    pub fn text(&self) -> &'of str {\n        'a: loop {\n            break 'a;\n        }\n        self.text\n    }\n}\n",
    ),
    (
        "pub fn first<'a>(all: &'a [u8]) -> &'a u8 {\n    |'a: loop {\n        while all.is_empty() {\n            continue |'a;\n        }\n        break |'a &all[0];\n    }\n}\n",
        "of",
        "pub fn first<'a>(all: &'a [u8]) -> &'a u8 {\n    'of: loop {\n        while all.is_empty() {\n            continue 'of;\n        }\n        break 'of &all[0];\n    }\n}\n",
    ),
    // What a condition binds, with more behind the block.
    (
        "pub fn last(list: &[u8]) -> u8 {\n    if let Some(|last) = list.last() {\n        *|last\n    } else if let [last, ..] = list {\n        *last\n    } else {\n        0\n    }\n}\n",
        "end",
        "pub fn last(list: &[u8]) -> u8 {\n    if let Some(end) = list.last() {\n        *end\n    } else if let [last, ..] = list {\n        *last\n    } else {\n        0\n    }\n}\n",
    ),
    (
        "pub fn sum(of: Option<u8>) -> u8 {\n    match unsafe { of } {\n        Some(|one) if |one > 1 => |one,\n        _ => 0,\n    }\n}\n",
        "it",
        "pub fn sum(of: Option<u8>) -> u8 {\n    match unsafe { of } {\n        Some(it) if it > 1 => it,\n        _ => 0,\n    }\n}\n",
    ),
    // The fields of a type that has other names.
    (
        "pub struct Pair<T, K> {\n    pub |left: T,\n    pub kind: K,\n}\npub type Small<T> = Pair<T, ()>;\ntype Least = Small<u8>;\nimpl std::ops::Neg for Pair<i8, u8> {\n    type Output = Small<i8>;\n    fn neg(self) -> Self::Output {\n        Self::Output { |left: -self.|left, kind: () }\n    }\n}\npub fn made(left: u8) -> Small<u8> {\n    let made = Least { |left: left, kind: () };\n    let Least { |left: size, .. } = made;\n    let all = vec![Small { |left: size, kind: () }, Small::<u8> { kind: (), |left: 1 }];\n    Small { |left: all[1].|left, kind: () }\n}\n",
        "first",
        "pub struct Pair<T, K> {\n    pub first: T,\n    pub kind: K,\n}\npub type Small<T> = Pair<T, ()>;\ntype Least = Small<u8>;\nimpl std::ops::Neg for Pair<i8, u8> {\n    type Output = Small<i8>;\n    fn neg(self) -> Self::Output {\n        Self::Output { first: -self.first, kind: () }\n    }\n}\npub fn made(left: u8) -> Small<u8> {\n    let made = Least { first: left, kind: () };\n    let Least { first: size, .. } = made;\n    let all = vec![Small { first: size, kind: () }, Small::<u8> { kind: (), first: 1 }];\n    Small { first: all[1].first, kind: () }\n}\n",
    ),
    (
        "pub enum Kind {\n    Slow { |delay: u8 },\n}\ntype Of = Kind;\npub fn kind(delay: u8) -> Kind {\n    match (Of::Slow { |delay: delay }) {\n        Of::Slow { |delay: 0 } => Kind::Slow { |delay: 1 },\n        Of::Slow { |delay: ref least } => Of::Slow { |delay: *least },\n    }\n}\n",
        "wait",
        "pub enum Kind {\n    Slow { wait: u8 },\n}\ntype Of = Kind;\npub fn kind(delay: u8) -> Kind {\n    match (Of::Slow { wait: delay }) {\n        Of::Slow { wait: 0 } => Kind::Slow { wait: 1 },\n        Of::Slow { wait: ref least } => Of::Slow { wait: *least },\n    }\n}\n",
    ),
];

/// The texts of all cases, each in a module of its own, where `new` takes the place of the one with this number.
fn all(with: Option<(usize, &str)>) -> String {
    let text = |number: usize, case: &str| match with {
        Some((at, text)) if at == number => text.to_string(),
        _ => case.replace('|', ""),
    };
    CASES.iter().enumerate().map(|(number, (case, ..))| format!("pub mod case{number} {{\n{}}}\n", text(number, case))).collect()
}

#[test]
fn a_rename_is_the_same_from_each_place() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::with("ridx_rename_places", &all(None)) else { return };
    let lib = e.lib.clone();
    // While the file is closed, while it is open, and with nothing left of the lines that were indexed.
    for state in ["closed", "open", "new"] {
        let text_of = |text: &str| if state == "new" { text.lines().map(|line| format!("{line} //\n")).collect::<String>() + BROKEN } else { text.to_string() };
        if state != "closed" {
            e.edit(&lib, &text_of(&all(None)));
        }
        for (number, (case, new_name, expected)) in CASES.iter().enumerate() {
            for (place, _) in case.match_indices('|') {
                let marked = all(Some((number, &format!("{}\u{1}{}", case[..place].replace('|', ""), case[place + 1..].replace('|', "")))));
                let mark = text_of(&marked).replace('\u{1}', "|");
                let found = e.renamed(&lib, &mark, new_name)[&lib].clone();
                assert_eq!(found, text_of(&all(Some((number, expected)))), "{state}: {}", &case[place..case.len().min(place + 20)]);
            }
        }
    }
}

/// The name of a field in text that is not indexed, behind each name of its type and in the call of a macro.
#[test]
fn the_names_of_fields_in_new_text() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::with("ridx_new_field_names", &all(None)) else { return };
    let lib = e.lib.clone();
    let added = "pub fn more(left: u8) {
    let _ = case9::Small { left: left, kind: () };
    let _ = vec![case9::Small { kind: (), left: 2 }, case9::Pair { left, kind: () }];
    let case9::Pair { left: _, .. } = case9::made(1);
    let _ = [case10::Kind::Slow { delay: 1 }];
}
";
    e.edit(&lib, &format!("{}{added}{BROKEN}", all(None)));
    let fields = [
        ("Small { le|ft: left", "pub left: T"),
        ("kind: (), le|ft: 2", "pub left: T"),
        ("Pair { le|ft: _", "pub left: T"),
        ("[case10::Kind::Slow { del|ay: 1", "Slow { delay: u8 }"),
    ];
    for (mark, declared) in fields {
        let found = e.ask("textDocument/definition", &lib, mark, json!({}))["result"].clone();
        let found = if found.is_array() { found[0].clone() } else { found };
        let line = found["range"]["start"]["line"].as_u64().unwrap_or_else(|| panic!("{mark}: {found}")) as usize;
        assert!(e.texts[&lib].lines().nth(line).unwrap().contains(declared), "{mark}: {line}");
        let hover = e.ask("textDocument/hover", &lib, mark, json!({}))["result"]["contents"]["value"].to_string();
        assert!(hover.contains(if declared.contains("left") { "left: " } else { "delay: " }), "{mark}: {hover}");
    }
}

#[test]
fn what_cannot_be_renamed() {
    let _lock = lock_indexer_test();
    let text = "pub fn ignored(_: u8, _: u8, text: &'static str, other: &'_ str) {\n    let _ = text;\n}\n";
    let Some(mut e) = Edited::with("ridx_rename_refused", text) else { return };
    let lib = e.lib.clone();
    for mark in ["ignored(|_", "u8, |_: u8", "let |_", "&'sta|tic", "&'|_ str"] {
        assert!(e.ask("textDocument/prepareRename", &lib, mark, json!({}))["error"].is_object(), "{mark}");
        assert!(e.ask("textDocument/rename", &lib, mark, json!({ "newName": "other" }))["error"].is_object(), "{mark}");
    }
}
