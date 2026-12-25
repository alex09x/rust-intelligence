/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What is offered behind `::` in unsaved text (issues #157 and #175): the variants and members of new, edited and renamed types and traits,
//! what a type parameter has by bounds that stand anywhere in the item, and only what can be named there.

use super::edited_questions_tests::Edited;
use super::lock_indexer_test;
use serde_json::{json, Value};

const LIB: &str = "pub mod parts;
use parts::{Extra, Kind, Made, Shown};
use std::fmt::Display;

pub struct Size(pub u8);

impl Size {
    pub const WIDE: u8 = 8;
    /// Makes one.
    pub fn made(size: u8) -> Size {
        Size(size)
    }
    fn own(&self) -> u8 {
        self.0
    }
}

pub type Big = Size;
";
const PARTS: &str = "#[derive(Clone)]
pub struct Made {
    pub size: u8,
}

impl Made {
    pub fn first() -> Made {
        Made { size: 1 }
    }
    fn hidden(&self) {}
    pub(crate) fn inside(&self) {}
}

pub trait Shown {
    type Unit;
    const DEEP: u8;
    fn show(&self) -> u8 {
        1
    }
    fn name() -> u8;
}

impl Shown for Made {
    type Unit = u8;
    const DEEP: u8 = 1;
    fn name() -> u8 {
        2
    }
}

pub trait Above: Shown + Default {
    type Left;
    fn above(&self);
}

pub enum Kind {
    Fast,
    Slow(u8),
}

impl Kind {
    pub fn quick() -> Kind {
        Kind::Fast
    }
}

pub trait Extra {
    fn extra(&self) -> u8 {
        0
    }
}

impl<T: std::fmt::Display> Extra for T {}

pub fn loose() {}

fn private() {}
";

/// What the prelude has for all types.
const FOR_ALL: [&str; 4] = ["into", "from", "try_into", "try_from"];

/// The items at the `¦` of `text`, the file `lib.rs`, or `parts.rs` with `in_parts`.
fn items(edited: &mut Edited, in_parts: bool, text: &str) -> Vec<Value> {
    let file = if in_parts { edited.shapes.clone() } else { edited.lib.clone() };
    edited.edit(&file, &text.replace('¦', ""));
    let answer = edited.ask("textDocument/completion", &file, &text.replace('¦', "|"), json!({}));
    answer["result"]["items"].as_array().unwrap_or_else(|| panic!("{answer} for\n{text}")).clone()
}

/// The names there in the order of the list, without those of [`FOR_ALL`].
fn offered(edited: &mut Edited, in_parts: bool, text: &str) -> String {
    let names = items(edited, in_parts, text).into_iter().map(|item| item["filterText"].as_str().or(item["label"].as_str()).unwrap().to_string());
    names.filter(|name| !FOR_ALL.contains(&name.as_str())).collect::<Vec<_>>().join(" ")
}

fn edited(name: &str) -> Option<Edited> {
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    Edited::of_files(name, &[("Cargo.toml", manifest), ("src/lib.rs", LIB), ("src/parts.rs", PARTS)])
}

#[test]
fn a_type_parameter_and_self_have_what_their_bounds_have() {
    let _lock = lock_indexer_test();
    let Some(mut edited) = edited("ridx_path_bounds") else { return };
    let above = "Left above Unit DEEP show name default";
    for (added, expected) in [
        ("fn ask<I>(items: I) -> Option<I::¦> where I: parts::Above { None }", "Left Unit"),
        ("fn ask<I>(items: I) -> Option<I::Le¦> where I: parts::Above { None }", "Left"),
        ("fn ask<I>(items: I, one: I::¦) where I: parts::Above {}", "Left Unit"),
        ("fn ask<I: parts::Above>(items: I) -> I::¦ { todo!() }", "Left Unit"),
        ("fn ask<I>(items: I) -> I::¦ where I: IntoIterator { todo!() }", "Item IntoIter"),
        ("fn ask<I>(items: I) where I: parts::Above { I::¦ }", above),
        ("fn ask<I>(items: I) where I: Shown, I::Unit: parts::Above { I::Unit::¦ }", above),
        ("struct Of<I>(I); impl<I> Of<I> { fn ask(&self) -> Option<I::¦> where I: Iterator { None } }", "Item"),
        ("struct Of<I>(I); impl<I> Iterator for Of<I::¦> where I: Iterator {}", "Item"),
        ("fn ask<I: IntoIterator>(items: I) -> <I::IntoIter as Iterator>::¦ { todo!() }", "Item"),
        // Those above a trait are not named through it.
        ("fn ask<I: parts::Above>(items: I) { <I as parts::Above>::¦ }", "Left above"),
        ("trait New: parts::Above { type Output; type Error; fn ask(&self) -> Self::¦; }", "Output Error Left Unit"),
        ("trait New: parts::Above { type Output; type Error; fn ask(&self) -> Result<Self::Ou¦, Self::Error>; }", "Output"),
        ("trait New: Shown { type Output; const SIZE: usize; fn ask(&self) -> usize { Self::¦ } }", "Output SIZE ask Unit DEEP show name"),
        ("impl Shown for Size { type Unit = u8; const DEEP: u8 = 1; fn name() -> Self::¦ { 1 } }", "Unit"),
    ] {
        assert_eq!(offered(&mut edited, false, &format!("{LIB}{added}\n")), expected, "{added}");
    }
}

#[test]
fn types_and_traits_of_unsaved_text_have_what_the_text_gives_them() {
    let _lock = lock_indexer_test();
    let Some(mut edited) = edited("ridx_path_members") else { return };
    for (what, text, expected) in [
        ("a type", format!("{LIB}fn ask() {{ Size::¦ }}"), "WIDE made own"),
        ("a renamed member", format!("{}fn ask() {{ Size::¦ }}", LIB.replace("fn made", "fn built")), "WIDE built own"),
        ("a new member, and one that is gone", format!("{}fn ask() {{ Size::¦ }}", LIB.replace("fn own(&self)", "fn new_one()")), "WIDE made new_one"),
        ("an alias", format!("{LIB}fn ask() {{ Big::¦ }}"), "WIDE made own"),
        ("a new alias", format!("{LIB}type Other = Big;\nfn ask() {{ Other::¦ }}"), "WIDE made own"),
        ("a new type", format!("{LIB}struct New;\nimpl New {{ const A: u8 = 1; fn new() -> New {{ New }} }}\nfn ask() {{ New::¦ }}"), "A new"),
        ("its `Self`", format!("{LIB}struct New;\nimpl New {{ const A: u8 = 1; fn new() -> New {{ Self::¦ }} }}\n"), "A new"),
        ("a new enum", format!("{LIB}enum New {{ One, Two(u8) }}\nimpl New {{ fn new() -> New {{ New::One }} }}\nfn ask() {{ New::¦ }}"), "One Two new"),
        ("a pattern", format!("{LIB}enum New {{ One, Two(u8) }}\nfn ask(new: New) {{ match new {{ New::¦ => {{}} }} }}"), "One Two"),
        ("a new trait", format!("{LIB}trait New {{ type Left; fn new() {{}} }}\nfn ask() {{ New::¦ }}"), "Left new"),
        ("types in a function", format!("{LIB}fn ask() {{\n    enum New {{ One, Two(u8) }}\n    impl New {{ fn new() -> New {{ New::One }} }}\n    New::¦\n}}"), "One Two new"),
        (
            "a new `impl` of a trait",
            format!("{LIB}impl Shown for Size {{ type Unit = u8; const DEEP: u8 = 1; fn name() -> u8 {{ 1 }} }}\nfn ask() {{ Size::¦ }}"),
            "WIDE made own DEEP show name",
        ),
        // `Extra` is there for all that can be displayed.
        (
            "a trait by a bound",
            format!("{LIB}impl Display for Size {{ fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{ Ok(()) }} }}\nfn ask() {{ Size::¦ }}"),
            "WIDE made own extra fmt to_string",
        ),
        ("a type of the index", format!("{LIB}fn ask() {{ Made::¦ }}"), "first inside DEEP show name clone clone_from to_owned clone_into"),
        ("without the traits", format!("{LIB}mod apart {{ fn ask() {{ crate::Made::¦ }} }}"), "first inside clone clone_from to_owned clone_into"),
        ("a trait as a type has it", format!("{LIB}fn ask() {{ <Made as Shown>::¦ }}"), "Unit DEEP show name"),
        ("a bound by a trait in a function", format!("{LIB}fn ask() {{\n    trait New {{ fn new(); }}\n    fn inner<T: New>() {{ T::¦ }}\n}}"), "new"),
        (
            "an `impl` for another argument",
            format!("{LIB}struct Of<T>(T);\nimpl Of<bool> {{ fn flag() {{}} }}\nimpl Of<u8> {{ fn byte() {{}} }}\ntype Bytes = Of<u8>;\nfn ask() {{ Bytes::¦ }}"),
            "byte",
        ),
        (
            "an `impl` for another argument than the one written",
            format!("{LIB}struct Of<T>(T);\nimpl Of<bool> {{ fn flag() {{}} }}\nimpl Of<u8> {{ fn byte() {{}} }}\nimpl<T> Of<T> {{ fn any() {{}} }}\nfn ask() {{ Of::<bool>::¦ }}"),
            "flag any",
        ),
        ("the same in brackets", format!("{LIB}struct Of<T>(T);\nimpl Of<bool> {{ fn flag() {{}} }}\nimpl Of<u8> {{ fn byte() {{}} }}\nfn ask() {{ <Of<u8>>::¦ }}"), "byte"),
        ("a primitive type", format!("{LIB}fn ask() {{ u8::MA¦ }}"), "MAX"),
        ("a primitive type and its module", format!("{LIB}fn ask() {{ use std::str; str::from_utf¦ }}"), "from_utf8 from_utf8_mut from_utf8_unchecked from_utf8_unchecked_mut"),
        ("the type of a module", format!("{LIB}fn ask() {{ use std::str; str::trim_st¦ }}"), "trim_start trim_start_matches"),
        ("a module with nothing in it", format!("{LIB}mod new {{}}\nfn ask() {{ new::¦ }}"), ""),
        ("a `use`", format!("{LIB}use Kind::¦;"), "Fast Slow"),
        ("a module", format!("{LIB}fn ask() {{ parts::¦ }}"), "Above Extra Kind loose Made Shown"),
        ("a module for a type", format!("{LIB}fn ask(_: parts::¦) {{}}"), "Above Extra Kind Made Shown"),
        ("a new module", format!("{LIB}mod new {{ pub fn one() {{}} fn two() {{}} pub struct Three; }}\nfn ask() {{ new::¦ }}"), "one Three"),
        ("the root", format!("{LIB}mod new {{ fn ask() {{ crate::Si¦ }} }}"), "Size"),
        ("the root without the crates of the compiler", format!("{LIB}mod new {{ fn ask() {{ crate::st¦ }} }}"), ""),
    ] {
        assert_eq!(offered(&mut edited, false, &text), expected, "{what} in\n{text}");
    }
    // In its own file a type has what is private there, and the other files have at once what was written there and no more what is gone.
    let inside = "start new_here hidden inside DEEP show name clone clone_from to_owned clone_into";
    let parts = PARTS.replace("fn first()", "fn start()").replace("    fn hidden", "    pub fn new_here() {}\n    fn hidden").replace("    Fast,\n", "    Fast,\n    Faster,\n");
    assert_eq!(offered(&mut edited, true, &format!("{parts}fn ask() {{ Made::¦ }}\n")), inside);
    assert_eq!(offered(&mut edited, false, &format!("{LIB}fn ask() {{ Kind::¦ }}\n")), "Fast Faster Slow quick");
    edited.edit(&edited.shapes.clone(), "");
    assert_eq!(offered(&mut edited, false, &format!("{LIB}fn ask() {{ parts::¦ }}\n")), "", "of the emptied module");
    edited.edit(&edited.shapes.clone(), &parts);
    assert_eq!(offered(&mut edited, false, &format!("{LIB}fn ask() {{ Made::¦ }}\n")), "start new_here inside DEEP show name clone clone_from to_owned clone_into");
}

#[test]
fn an_item_behind_a_path_is_written_as_a_call_and_has_its_docs() {
    let _lock = lock_indexer_test();
    let Some(mut edited) = edited("ridx_path_items") else { return };
    let text = format!("{}fn ask() {{ Size::¦ }}\n", LIB.replace("made(size: u8)", "made(\n        size: u8,\n        deep: bool,\n    )"));
    let found = items(&mut edited, false, &text);
    let made = found.iter().find(|item| item["label"] == "made").unwrap();
    assert_eq!(made["detail"], "pub fn made( size: u8, deep: bool, ) -> Size");
    let resolved = edited.server.send(json!({ "method": "completionItem/resolve", "params": made }));
    assert_eq!(resolved["result"]["documentation"]["value"], "Makes one.");
    // Under another name it has the docs of its own.
    let found = items(&mut edited, false, &format!("{LIB}mod new {{\n    /// Works.\n    fn own(size: u8) {{}}\n    pub(crate) use own as other;\n}}\nfn ask() {{ new::¦ }}\n"));
    let other = found.iter().find(|item| item["label"] == "other").unwrap();
    assert_eq!(other["data"]["ridxDecl"]["name"], "own");
    let resolved = edited.server.send(json!({ "method": "completionItem/resolve", "params": other }));
    assert_eq!(resolved["result"]["documentation"]["value"], "Works.");
    // What a trait gives a type is noted with it.
    let found = items(&mut edited, false, &format!("{LIB}fn ask() {{ Made::¦ }}\n"));
    let show = found.iter().find(|item| item["filterText"] == "show").unwrap();
    assert!(show.to_string().contains("(as Shown)"), "{show}");
    // An expression in a type.
    assert_eq!(offered(&mut edited, false, &format!("{LIB}fn ask(_: [u8; std::mem::size_o¦]) {{}}\n")), "size_of size_of_val size_of_val_raw");
}
