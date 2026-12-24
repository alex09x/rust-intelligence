/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An edit can change the type of a variable whose own line stays as it was: hover and inlay hints show the type of now (issue #151).

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use serde_json::json;
use std::path::PathBuf;

const LIB: &str = "pub mod far;
pub mod items;

pub struct Parts {
    pub size: u16,
    pub name: String,
}

pub fn made() -> u8 {
    1
}

pub type Alias = u8;

pub fn aliased() -> Alias {
    1
}

pub fn uses(parts: Parts) {
    let first = 1u8;
    let size = parts.size;
    let sizes = vec![size];
    let made = made();
    let aliased = aliased();
    let copy = first;
    let turned = sizes
        .iter()
        .rev();
    let name = parts.name;
}
";
const FAR: &str = "pub fn far(parts: crate::Parts) {
    let size = parts.size;
    let made = crate::made();
}
";

/// One of each kind of item, and what is made of it.
const ITEMS: &str = "pub const LIMIT: u8 = 1;
pub static NAMES: [u8; 2] = [1, 2];
pub struct Pair(pub u8, pub u16);
pub struct Named<'n> {
    pub name: &'n str,
}
pub enum Kind {
    One(u8),
    Two { two: u8 },
}
pub trait Has {
    fn has(&self) -> u8 {
        1
    }
}
impl Has for Pair {}
impl Pair {
    pub fn long(&self) -> u8 {
        1
    }
    pub fn wide(&self) -> u16 {
        1
    }
}
pub fn same<T>(value: T) -> Option<T> {
    Some(value)
}

pub fn items(pair: Pair, kind: Kind, named: Named) {
    let limit = LIMIT;
    let names = NAMES;
    let first = pair.0;
    let has = pair.has();
    let long = pair.long();
    let wide = pair.wide();
    let same = same(1u8);
    let made = Pair(1, 2);
    let name = named;
    if let Kind::One(one) = kind {}
}
";

struct Project {
    server: Server,
    src: PathBuf,
    _dir: TestDir,
}

impl Project {
    fn new() -> Option<Self> {
        let driver = find_driver_binary()?;
        let dir = new_test_dir("ridx_changed_types");
        let root = dir.0.canonicalize().unwrap().join("app");
        write(&root, "Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n");
        write(&root, "src/lib.rs", LIB);
        write(&root, "src/far.rs", FAR);
        write(&root, "src/items.rs", ITEMS);
        try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");
        Some(Self { server: Server::start(&root), src: root.join("src"), _dir: dir })
    }

    /// The labels of all type hints of `file` with `text`, in their order.
    fn hints(&mut self, file: &str, text: &str) -> Vec<String> {
        let uri = self.server.open_with(&self.src.join(file), text);
        let range = json!({ "start": { "line": 0, "character": 0 }, "end": { "line": text.lines().count(), "character": 0 } });
        let hints = self.server.send(json!({ "method": "textDocument/inlayHint", "params": { "textDocument": { "uri": uri }, "range": range } }));
        hints["result"].as_array().unwrap().iter().filter(|hint| hint["kind"] == 1).map(|hint| hint["label"].as_str().unwrap().trim_start_matches(": ").to_string()).collect()
    }

    /// What hover shows for the variable `name` where `file` declares it.
    fn hover(&mut self, file: &str, text: &str, name: &str) -> String {
        let uri = self.server.open_with(&self.src.join(file), text);
        let (line, character) = place(text, &format!("let |{name} ="));
        let hover = self.server.send(json!({ "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": character } } }));
        hover["result"]["contents"]["value"].as_str().unwrap_or_default().lines().find(|line| line.starts_with("let ")).unwrap_or_default().to_string()
    }
}

/// The hints of `LIB` in their order, with others in place of some.
fn with(others: &[(usize, &str)]) -> Vec<String> {
    let mut hints = ["u8", "u16", "Vec<u16>", "u8", "u8", "u8", "Rev<Iter<'_, u16>>", "Vec<u16>", "Iter<'_, u16>", "String"].map(str::to_string).to_vec();
    others.iter().for_each(|&(at, ty)| hints[at] = ty.to_string());
    hints
}

#[test]
fn hints_have_the_types_of_now() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new() else { return };
    assert_eq!(project.hints("lib.rs", LIB), with(&[]));
    assert_eq!(project.hints("far.rs", FAR), ["u16", "u8"]);
    // What does not change a type changes no hint.
    let added = format!("pub struct Added;\n{}", LIB.replace("    let copy = first;", "    let more = 'c';\n    let copy = first;"));
    let mut expected = with(&[]);
    expected.insert(5, "char".to_string());
    assert_eq!(project.hints("lib.rs", &added), expected);

    let wide = [(1, "u32"), (2, "Vec<u32>"), (6, "Rev<Iter<'_, u32>>"), (7, "Vec<u32>"), (8, "Iter<'_, u32>")];
    assert_eq!(project.hints("lib.rs", &LIB.replace("size: u16", "size: u32")), with(&wide));
    assert_eq!(project.hints("lib.rs", &LIB.replace("made() -> u8", "made() -> u64")), with(&[(3, "u64")]));
    // Through an alias, and from a line of the same function.
    assert_eq!(project.hints("lib.rs", &LIB.replace("Alias = u8", "Alias = i8")), with(&[(4, "i8")]));
    assert_eq!(project.hints("lib.rs", &LIB.replace("= 1u8", "= 1i64")), with(&[(0, "i64"), (5, "i64")]));
    assert_eq!(project.hints("lib.rs", LIB), with(&[]));
}

#[test]
fn each_kind_of_item_is_read_from_the_text() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new() else { return };
    let known = ["u8", "[u8; 2]", "u8", "u8", "u8", "u16", "Option<u8>", "Pair", "Named<'_>", "u8"];
    assert_eq!(project.hints("items.rs", ITEMS), known);
    type Hints<'t> = &'t [(usize, &'t str)];
    let edits: [(&str, &str, Hints<'_>); 14] = [
        ("LIMIT: u8", "LIMIT: u32", &[(0, "u32")]),
        ("NAMES: [u8; 2]", "NAMES: [u16; 2]", &[(1, "[u16; 2]")]),
        ("Pair(pub u8", "Pair(pub i8", &[(2, "i8")]),
        ("fn has(&self) -> u8", "fn has(&self) -> i32", &[(3, "i32")]),
        ("fn long(&self) -> u8", "fn long(&self) -> Kind", &[(4, "Kind")]),
        ("-> Option<T>", "-> Vec<T>", &[(6, "Vec<u8>")]),
        ("One(u8)", "One(i16)", &[(9, "i16")]),
        // What is added to an item changes nothing about the rest of it.
        ("pub fn wide", "pub fn new(&self) {}\n    pub fn wide", &[]),
        ("fn has(&self)", "fn new(&self) {}\n    fn has(&self)", &[]),
        ("impl Has for Pair {}", "impl Has for Pair {\n    fn has(&self) -> u8 {\n        2\n    }\n}", &[]),
        ("    Two {", "    New,\n    Two {", &[]),
        ("pub u16);", "pub u16, pub char);", &[]),
        ("    pub name: &'n str,", "    pub name: &'n str,\n    pub new: u8,", &[]),
        ("pub struct Pair", "#[derive(Clone)]\npub struct Pair", &[]),
    ];
    for (from, to, changed) in edits {
        assert_eq!(ITEMS.matches(from).count(), 1, "{from}");
        let mut expected = known;
        changed.iter().for_each(|&(at, ty)| expected[at] = ty);
        assert_eq!(project.hints("items.rs", &ITEMS.replace(from, to)), expected, "{to}");
    }
}

/// `impl`s that are read from the text: typed below, or edited.
const TYPED: &str = "
pub struct Count(u8);
impl Iterator for Count {
    type Item = u16;
    fn next(&mut self) -> Option<Self::Item> {
        let next: Option<Self::Item> = None;
        next
    }
}
impl std::ops::Index<usize> for Count {
    type Output = u32;
    fn index(&self, at: usize) -> &u32 {
        &1
    }
}
pub trait Mixed<With = Self> {
    type Made;
}
impl Mixed for Count {
    type Made = i8;
}
fn mixed<T: Mixed>(value: T) -> T::Made {
    panic!()
}
impl std::ops::Add for Count {
    type Output = u64;
    fn add(self, with: Count) -> u64 {
        1
    }
}
impl std::future::Future for Count {
    type Output = char;
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<char> {
        std::task::Poll::Pending
    }
}
pub struct Kept<I, F> {
    from: I,
    keep: F,
}
impl<I: Iterator, F> Kept<I, F>
where
    F: FnMut(&I::Item) -> bool,
{
    pub fn first(&mut self) {
        let item = self.from.next();
        let is_kept = (self.keep)(item.as_ref().unwrap());
        let shown = self.from.by_ref().map(|value| value);
    }
}
pub trait Longer: Iterator {
    fn longer(self, by: Self::Item)
    where
        Self: Sized,
    {
        let of = by;
    }
}
pub struct Named(String, u8);
impl From<u8> for Named {
    fn from(small: u8) -> Self {
        let small = small;
        panic!()
    }
}
impl From<String> for Named {
    fn from(name: String) -> Self {
        let name = name;
        panic!()
    }
}
pub async fn typed(count: Count) {
    for each in count {}
    let all = Count(1).collect::<Vec<_>>();
    let at = Count(1)[0];
    let sum = Count(1) + Count(2);
    let ready = Count(1).await;
    let mixed = mixed(Count(1));
}
";

#[test]
fn an_impl_in_the_text_counts() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new() else { return };
    let expected = |hints: Vec<String>| {
        assert_eq!(hints[..2], ["Option<<I as Iterator>::Item>", "bool"]);
        assert_eq!(hints[3..], ["<I as Iterator>::Item", "<Self as Iterator>::Item", "u8", "String", "u16", "Vec<u16>", "u32", "u64", "char", "i8"]);
    };
    let typed = format!("{FAR}{TYPED}");
    expected(project.hints("far.rs", &typed)[2..].to_vec());
    // The same with an index of it, after an edit in each `impl`.
    write(&project.src, "far.rs", &typed);
    let _ = project.server.send(json!({ "method": "shutdown" }));
    let Some(driver) = find_driver_binary() else { return };
    let root = project.src.parent().unwrap().to_path_buf();
    try_run_indexing(index_opts(&root, &project._dir.0.join("cas"), &driver)).expect("index");
    project.server = Server::start(&root);
    expected(project.hints("far.rs", &typed)[2..].to_vec());
    let edited = typed.replace("    fn ", "    #[allow(dead_code)]\n    fn ").replace("    pub fn first", "    #[allow(dead_code)]\n    pub fn first");
    expected(project.hints("far.rs", &edited)[2..].to_vec());
}

#[test]
fn hover_has_the_type_of_now() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new() else { return };
    assert_eq!(project.hover("lib.rs", LIB, "size"), "let size: u16");
    assert_eq!(project.hover("lib.rs", &LIB.replace("size: u16", "size: u32"), "sizes"), "let sizes: Vec<u32>");
    assert_eq!(project.hover("lib.rs", &LIB.replace("= 1u8", "= 1i64"), "copy"), "let copy: i64");
    // The field is gone.
    let without = LIB.replace("    pub size: u16,\n", "");
    assert_eq!(project.hover("lib.rs", &without, "size"), "let size");
    assert_eq!(project.hover("lib.rs", &without, "name"), "let name: String");
    // Where it is used, and without the size that it had.
    let wide = LIB.replace("size: u16", "size: u32");
    let mut whole = |text: &str, mark: &str| project.server.ask("hover", &project.src.join("lib.rs"), text, mark)["contents"]["value"].as_str().unwrap().to_string();
    let (before, after) = (whole(LIB, "vec![|size]"), whole(&wide, "vec![|size]"));
    assert!(before.contains("let size: u16") && before.contains("size = 2"), "{before}");
    assert!(after.contains("let size: u32") && !after.contains("size ="), "{after}");
    let (before, after) = (whole(LIB, "struct |Parts"), whole(&wide, "struct |Parts"));
    assert!(before.contains("size = 32") && !after.contains("size ="), "{before}\n{after}");
    // One that holds the edited type has another size too, and none of a body changes it.
    let (holds, body) = (whole(&wide, "uses(|parts"), whole(&LIB.replace("= 1u8", "= 1i64"), "struct |Parts"));
    assert!(!holds.contains("size =") && body.contains("size = 32"), "{holds}\n{body}");
}
