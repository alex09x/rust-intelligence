/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Renames of what unsaved text declares or uses: all places change, in each file that is open, or none does (issue #187).

use super::edited_questions_tests::{Edited, BROKEN, LIB, SHAPES};
use super::lock_indexer_test;
use serde_json::json;
use std::path::PathBuf;

/// `code` with `new` for each `«name»`, and with both for `«+name»`, a field and its value at once. The other names between `«»` are as they stand.
pub(super) fn with_name(code: &str, name: &str, new: &str) -> String {
    let mut text = String::new();
    let mut rest = code;
    while let Some((before, (marked, after))) = rest.split_once('«').and_then(|(before, rest)| Some((before, rest.split_once('»')?))) {
        // `«Fresh.side»` is the field `side` of `Fresh`.
        let (both, marked) = marked.strip_prefix('+').map_or((false, marked), |marked| (true, marked));
        let own = marked.rsplit('.').next().unwrap();
        text += before;
        text += &match (marked == name, both) {
            (true, true) if new != own => format!("{new}: {own}"),
            (true, _) => new.to_string(),
            (false, _) => own.to_string(),
        };
        rest = after;
    }
    text + rest
}

/// Checks that a rename of `name` changes all places that `lib` and `shapes`, added to the two files, have it at, asked at each one.
fn renames_all(e: &mut Edited, (lib, shapes): (&str, &str), name: &str, new: &str) {
    renames_in(e, [format!("{LIB}{lib}{BROKEN}"), format!("{SHAPES}{shapes}")], name, new);
}

/// The same for the whole texts of the two files.
fn renames_in(e: &mut Edited, [lib, shapes]: [String; 2], name: &str, new: &str) {
    let files = [(e.lib.clone(), lib), (e.shapes.clone(), shapes)];
    let own = name.rsplit('.').next().unwrap();
    for (file, code) in &files {
        e.edit(file, &with_name(code, name, own));
    }
    let expected: Vec<(PathBuf, String)> = files.iter().map(|(file, code)| (file.clone(), with_name(code, name, new))).collect();
    for (file, code) in &files {
        for (at, _) in code.match_indices(&format!("«{name}»")) {
            let at = with_name(&code[..at], name, own).len();
            let answer = e.ask_at("textDocument/rename", file, at, json!({ "newName": new }));
            let renamed = e.after(&answer).unwrap_or_else(|| panic!("{name} at {at}: {answer}"));
            for (file, text) in &expected {
                assert_eq!(&renamed[file], text, "{name} at {at}");
            }
        }
    }
}

#[test]
fn a_new_field_and_a_new_variant() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_new_parts") else { return };
    let lib = "pub struct Fresh {
    pub «Fresh.side»: u8,
    more: u8,
}
pub enum Kind {
    «Kind.Plain»,
    «Kind.Two» { «Two.side»: u8 },
}
pub fn made(side: u8) -> Fresh {
    let one = Fresh { «+Fresh.side», more: 2 };
    let Fresh { «Fresh.side»: taken, .. } = &one;
    let kind = Kind::«Kind.Two» { «Two.side»: *taken };
    if let Kind::«Kind.Two» { «Two.side»: a } = kind {
        assert!(a > one.«Fresh.side» + side);
    }
    vec![Fresh { «Fresh.side»: 1, more: 2 }].remove(0)
}
";
    let shapes = "
pub fn far(of: &crate::Fresh) -> crate::Kind {
    let again = crate::Fresh { «Fresh.side»: of.«Fresh.side», ..crate::made(1) };
    match again.«Fresh.side» {
        1 => crate::Kind::«Kind.Plain»,
        _ => crate::Kind::«Kind.Two» { «Two.side»: 1 },
    }
}
";
    for (name, new) in [("Fresh.side", "edge"), ("Two.side", "edge"), ("Kind.Plain", "Flat"), ("Kind.Two", "Both")] {
        renames_all(&mut e, (lib, shapes), name, new);
    }
}

/// An implementation goes with the item of its trait, in a trait of the index and in a new one.
#[test]
fn an_item_of_a_trait_that_new_text_implements() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_new_implementations") else { return };
    let lib = "pub trait Fresh {
    type «Made»;
    const «MOST»: u8;
    fn «fresh»(&self) -> Self::«Made»;
    fn twice(&self) -> (Self::«Made», Self::«Made») {
        (self.«fresh»(), self.«fresh»())
    }
}
impl Fresh for Config {
    type «Made» = u8;
    const «MOST»: u8 = 1;
    fn «fresh»(&self) -> Self::«Made» {
        self.size + Self::«MOST»
    }
}
pub fn again(config: &Config) -> u8 {
    struct Inner;
    impl Fresh for Inner {
        type «Made» = u8;
        const «MOST»: u8 = 2;
        fn «fresh»(&self) -> u8 {
            1
        }
    }
    config.«fresh»() + Fresh::«fresh»(config) + <Config as Fresh>::«fresh»(config) + Inner.«fresh»()
}
";
    let shapes = "
impl crate::Fresh for Shape {
    type «Made» = u8;
    const «MOST»: u8 = 3;
    fn «fresh»(&self) -> u8 {
        <crate::Config as crate::Fresh>::«MOST»
    }
}
";
    for (name, new) in [("fresh", "newest"), ("Made", "Given"), ("MOST", "LIMIT")] {
        renames_all(&mut e, (lib, shapes), name, new);
    }
    let twins = "pub fn within() {
    #[allow(non_camel_case_types)]
    trait Twins {
        type same;
        fn «same»();
    }
    impl Twins for u8 {
        type same = u8;
        fn «same»() {}
    }
    <u8 as Twins>::«same»();
}
";
    renames_all(&mut e, (twins, ""), "same", "alike");

    // The index has the trait, and one of the implementations.
    let (file, shapes) = (e.lib.clone(), e.shapes.clone());
    let now = format!("{LIB}impl Grows for Config {{\n    fn by(&self) -> u8 {{\n        self.size\n    }}\n}}\npub fn third(config: &Config) -> u8 {{\n    config.by() + Grows::by(config)\n}}\n{BROKEN}");
    e.edit(&shapes, SHAPES);
    e.edit(&file, &now);
    let renamed = |text: &str| text.replace("fn by(", "fn most(").replace(".by()", ".most()").replace("::by(", "::most(");
    for (at, mark) in [(&file, "    fn b|y(&self)"), (&file, "config.b|y()"), (&file, "Grows::b|y("), (&shapes, "    fn b|y(&self) -> u8;"), (&file, "shape.b|y()")] {
        let texts = e.renamed(at, mark, "most");
        assert_eq!([&texts[&file], &texts[&shapes]], [&renamed(&now), &renamed(SHAPES)], "{mark}");
    }
}

/// The names in a file that the index does not have yet are uses of its items, also in code that a `#[cfg(…)]` leaves out.
#[test]
fn a_new_file_that_uses_items_of_the_index() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_new_file_uses") else { return };
    let (lib, shapes, fresh) = (e.lib.clone(), e.shapes.clone(), e.lib.with_file_name("fresh.rs"));
    let now_lib = format!("{LIB}mod fresh;\n");
    let text = "use crate::shapes::Shape as Form;
use crate::{limit, Config};

pub fn fresh(config: &Config, form: &Form) -> u8 {
    let Config { size } = config;
    size + form.side + limit() + crate::limit()
}

#[cfg(elsewhere)]
pub fn other(config: Config) -> u8 {
    config.size + limit()
}

#[cfg(elsewhere)]
mod left {
    use super::*;

    pub fn last(config: Config) -> u8 {
        config.size + limit() + crate :: limit()
    }

    #[cfg(any(any()))]
    pub fn others<Config>(config: Config) -> Config {
        let limit = || config;
        limit()
    }
}

#[cfg(elsewhere)]
use crate::other::Shape;
#[cfg(not(elsewhere))]
use crate::shapes::Shape;

#[cfg(elsewhere)]
pub fn far(_: Shape) {}
#[cfg(not(elsewhere))]
pub fn far(_: Shape) {}
";
    e.edit(&lib, &now_lib);
    e.edit(&fresh, text);
    for (file, mark) in [(&lib, "pub fn lim|it()"), (&fresh, "form.side + lim|it()"), (&fresh, "crate::lim|it()"), (&shapes, "crate::lim|it()")] {
        let texts = e.renamed(file, mark, "most");
        let expected = [&now_lib, SHAPES, text].map(|text| text.replace("limit()", "most()").replace("limit,", "most,").replace("        most()\n", "        limit()\n"));
        assert_eq!([&texts[&lib], &texts[&shapes], &texts[&fresh]], [&expected[0], &expected[1], &expected[2]], "{mark}");
        let found = e.ask("textDocument/references", file, mark, json!({ "context": { "includeDeclaration": true } }))["result"].clone();
        assert_eq!(e.lines(&found, file, "limit").iter().filter(|place| place.starts_with("fresh")).count(), 6, "{mark}");
    }
    // Each is asked about in the code that is left out, too.
    let (before, generic) = text.split_once("    pub fn others<").unwrap();
    for (file, mark) in [(&lib, "pub struct Con|fig"), (&fresh, "other(config: Con|fig)"), (&fresh, "last(config: Con|fig)")] {
        assert_eq!(e.renamed(file, mark, "Whole")[&fresh], format!("{}    pub fn others<{generic}", before.replace("Config", "Whole")), "{mark}");
    }
    for (file, mark) in [(&lib, "pub si|ze: u8"), (&fresh, "        config.si|ze")] {
        let expected = text.replace("Config { size }", "Config { width: size }").replace("config.size", "config.width");
        assert_eq!(e.renamed(file, mark, "width")[&fresh], expected, "{mark}");
    }
    // Of two `use`s that give one name, the one with the condition of the code.
    let texts = e.renamed(&shapes, "pub struct Sha|pe", "Figure");
    let expected = text.replace("Shape as Form", "Figure as Form").replace("shapes::Shape;", "shapes::Figure;");
    assert_eq!(texts[&fresh], expected.replace("#[cfg(not(elsewhere))]\npub fn far(_: Shape)", "#[cfg(not(elsewhere))]\npub fn far(_: Figure)"));
    // The name that the new `use` gives.
    for mark in ["as Fo|rm;", "form: &Fo|rm"] {
        let texts = e.renamed(&fresh, mark, "Figure");
        assert_eq!([&texts[&fresh], &texts[&shapes]], [&text.replace("Form", "Figure"), SHAPES], "{mark}");
    }
}

/// The code that uses an item can be there, and be indexed, before the item is. The lines behind `// new` are written later.
#[test]
fn an_item_that_is_written_after_its_uses() {
    let _lock = lock_indexer_test();
    let lib = "pub mod shapes;
use shapes::{Grows, Shape};
use std::fmt::*;

pub struct Config {
    pub size: u8,
    pub «extra»: u8, // new
}
impl std::ops::Deref for Config {
    type Target = str;
    fn deref(&self) -> &str {
        \"\"
    }
}
impl Config {
    pub fn «len»(&self) -> usize { 0 } // new
}
pub fn «later»() -> u8 { 1 } // new
pub struct «Error»; // new

pub fn caller(config: &Config, shape: &Shape) -> u8 {
    let Config { «extra»: taken, .. } = config;
    «later»() + taken + config.«extra» + Grows::«again»(shape) + shape.«again»()
}
// The index knows the ones of `str` and of `std::fmt`.
pub fn known(config: &Config) -> (usize, «Error») {
    (config.«len»(), «Error»)
}
#[allow(unused_macros)]
macro_rules! takes {
    ($of:expr) => {
        $of.unread
    };
}
pub struct More {
    pub unread: u8, // new
}
";
    let shapes = "pub struct Shape {
    pub side: u8,
}
pub trait Grows {
    fn by(&self) -> u8;
    fn «again»(&self) -> u8; // new
}
impl Grows for Shape {
    fn by(&self) -> u8 {
        self.side
    }
    fn «again»(&self) -> u8 {
        crate::«later»()
    }
}
";
    let before = |code: &str| with_name(code, "", "").lines().filter(|line| !line.ends_with("// new")).map(|line| format!("{line}\n")).collect::<String>();
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let (lib_before, shapes_before) = (before(lib), before(shapes));
    let Some(mut e) = Edited::of_files("ridx_written_later", &[("Cargo.toml", manifest), ("src/lib.rs", &lib_before), ("src/shapes.rs", &shapes_before)]) else { return };
    // While the other file is closed.
    let file = e.lib.clone();
    e.edit(&file, &with_name(lib, "", ""));
    let texts = e.renamed(&file, "    lat|er() + taken", "last");
    assert_eq!([&texts[&file], &texts[&e.shapes]], [&with_name(lib, "later", "last"), &shapes_before.replace("later", "last")]);
    for (name, new) in [("later", "last"), ("extra", "other"), ("again", "twice"), ("len", "count"), ("Error", "Failure")] {
        renames_in(&mut e, [lib.to_string(), shapes.to_string()], name, new);
    }
    // No compiled code tells what the macro names, and what is no name is refused.
    for (mark, new, why) in [("pub unr|ead", "other", "that part of the macro"), ("fn lat|er", "1st", "not a valid Rust identifier")] {
        let answer = e.ask("textDocument/rename", &file, mark, json!({ "newName": new }));
        assert!(answer["error"]["message"].as_str().is_some_and(|error| error.contains(why)), "{mark}: {answer}");
    }
}

/// A macro that nothing calls can name a new item. No compiled code tells whether it does.
#[test]
fn a_macro_in_a_file_that_is_not_open() {
    let _lock = lock_indexer_test();
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let macros = "#[allow(unused_macros)]\nmacro_rules! wide {\n    ($of:expr) => {\n        $of.fresh > 1\n    };\n}\n";
    let lib_text = format!("mod macros;\n{LIB}");
    let files = [("Cargo.toml", manifest), ("src/lib.rs", &lib_text), ("src/shapes.rs", SHAPES), ("src/macros.rs", macros)];
    let Some(mut e) = Edited::of_files("ridx_new_in_macros", &files) else { return };
    let lib = e.lib.clone();
    let now = lib_text.replace("    pub size: u8,\n}", "    pub size: u8,\n    pub fresh: u8,\n    pub newer: u8,\n}");
    e.edit(&lib, &now);
    let answer = e.ask("textDocument/rename", &lib, "pub fre|sh: u8", json!({ "newName": "other" }));
    assert!(answer["error"]["message"].as_str().is_some_and(|error| error.contains("macros.rs") && error.contains("that part of the macro")), "{answer}");
    assert_eq!(e.renamed(&lib, "pub new|er: u8", "other")[&lib], now.replace("newer", "other"));
}

/// In the call of a macro a type and a value can have one name.
#[test]
fn a_type_and_a_value_of_one_name() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_new_twins") else { return };
    let lib = "macro_rules! takes {
    ($of:ty, $most:expr) => {
        const _: Option<$of> = None;
    };
}
pub enum «Err»<T> {
    One(T),
}
takes!(«Err»<u8>, 1);
pub struct «type.Most» {
    pub of: u8,
}
#[allow(non_upper_case_globals)]
pub const «const.Most»: u8 = 1;
pub struct Wide<const N: usize>;
pub const «WIDTH»: usize = 1;
pub fn compared(two: u8) -> Result<«type.Most», u8> {
    takes!(«Err»<«type.Most»>, 1);
    takes!(Wide<«WIDTH»>, 1);
    takes!(Wide<{ «WIDTH» }>, 1);
    assert!(«const.Most»<two && two>«const.Most», \"{}\", «const.Most»);
    Err(two)
}
// Behind names that nothing has.
pub fn unknown(_: other::Of<«type.Most»>, _: crate::shapes::Of<«type.Most»>::Made<«type.Most»>) -> Self::Of<«type.Most»> {}
";
    for (name, new) in [("Err", "Failed"), ("type.Most", "Whole"), ("const.Most", "LIMIT"), ("WIDTH", "COUNT")] {
        renames_all(&mut e, (lib, ""), name, new);
    }
}

/// What cannot be told stays as a whole.
#[test]
fn renames_that_are_refused() {
    let _lock = lock_indexer_test();
    let Some(mut e) = Edited::new("ridx_new_refused") else { return };
    let lib = e.lib.clone();
    let now = format!("{LIB}mod later;\nimpl std::fmt::Display for Config {{\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{\n        f.write_str(\"\")\n    }}\n}}\nimpl Unknown for Config {{\n    fn unknown(&self) {{}}\n}}\n{BROKEN}");
    e.edit(&lib, &now);
    for (mark, why) in [("mod la|ter", "the file of the module"), ("fn unk|nown", "the trait that it implements"), ("fn f|mt", "")] {
        let answer = e.ask("textDocument/rename", &lib, mark, json!({ "newName": "other" }));
        assert!(answer["error"]["message"].as_str().is_some_and(|error| error.contains(why)), "{mark}: {answer}");
    }
}
