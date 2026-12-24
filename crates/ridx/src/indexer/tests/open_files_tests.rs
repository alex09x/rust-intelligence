/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What is typed or edited in one open file has its types in the other files of the crate (issue #143).

use super::failed_build_tests::write;
use super::open_project::Project;
use super::*;

macro_rules! text {
    ($name:literal) => {
        include_str!(concat!("open_files/", $name, ".txt"))
    };
}

/// Files with their texts of now, and the files that use what is in them.
const OPEN: [(&str, &str); 4] = [("fresh.rs", text!("fresh")), ("edited.rs", text!("edited")), ("one.rs", text!("one")), ("two.rs", text!("two"))];
const USES: [(&str, &str); 3] = [("uses_fresh.rs", text!("uses_fresh")), ("uses_edited.rs", text!("uses_edited")), ("uses_refs.rs", text!("uses_refs"))];

/// The package before all that was typed.
fn project() -> Option<Project> {
    let lib = "pub mod edited;\npub mod fresh;\npub mod kept;\npub mod one;\npub mod two;\npub mod uses_edited;\npub mod uses_fresh;\npub mod uses_refs;\n";
    let mut files = vec![("lib.rs", lib), ("edited.rs", text!("edited_before")), ("kept.rs", text!("kept"))];
    files.extend(["fresh.rs", "one.rs", "two.rs", "uses_fresh.rs", "uses_edited.rs", "uses_refs.rs"].map(|file| (file, "")));
    Project::new(&files)
}

#[test]
fn types_are_those_that_the_compiler_finds_once_all_is_saved() {
    let _lock = lock_indexer_test();
    let Some(mut project) = project() else { return };
    for (file, text) in OPEN {
        project.open(file, text);
    }
    let open = USES.map(|(file, text)| project.types(file, text));
    OPEN.iter().chain(&USES).for_each(|(file, text)| write(&project.src, file, text));
    project.index_again();
    let saved = USES.map(|(file, text)| project.types(file, text));
    for (open, saved) in open.iter().zip(&saved) {
        assert!(saved.len() > 5 && !saved.iter().any(|ty| ty.ends_with('?')), "{saved:#?}");
        assert_eq!(open, saved);
    }
}

#[test]
fn members_of_the_types_of_another_open_file_are_offered_and_found() {
    let _lock = lock_indexer_test();
    let Some(mut project) = project() else { return };
    for (file, text) in OPEN {
        project.open(file, text);
    }
    let uses = "use crate::edited::{Far, Tr};
use crate::fresh::{self, Has};
pub fn typed(far: Far) {
    let made = fresh::Fresh::made(1);
    let part = made.part();
    let inner = made.inner;
    let more = far.more;
    let wide = made.map;
    let third = far.third(1);
    made.;
    far.;
}
";
    let made = project.members("uses_refs.rs", uses, "    made.|;");
    let of_far = project.members("uses_refs.rs", uses, "    far.|;");
    let has = |members: &[String], names: &[&str]| {
        names.iter().filter(|name| !members.iter().any(|member| member == *name || member.starts_with(&format!("{name}(")))).map(|name| name.to_string()).collect::<Vec<_>>()
    };
    assert_eq!(has(&made, &["inner", "map", "part", "with", "try_it", "has", "make", "list", "clone", "next", "to_string"]), [""; 0], "{made:?}");
    assert_eq!(has(&of_far, &["known", "kept", "more", "get", "added", "first", "second", "third", "out", "to_string"]), [""; 0], "{of_far:?}");
    // What an edit took away is not offered, nor a function without `self`, nor what is not implemented: `Far` is not `Clone`.
    assert_eq!(has(&of_far, &["gone", "made", "next", "has", "clone", "to_owned"]).len(), 6, "{of_far:?}");
    // Nor what the other module keeps to itself.
    assert_eq!(has(&made, &["to_owned", "own", "secret"]), ["own", "secret"], "{made:?}");

    let mut definition = |mark: &str| project.definition("uses_refs.rs", uses, mark, &OPEN).unwrap_or_default();
    assert_eq!(definition("made.|part()"), "fresh.rs: pub fn part(&self) -> i8 {");
    assert_eq!(definition("made.|inner"), "fresh.rs: pub inner: i64,");
    assert_eq!(definition("made.|map"), "fresh.rs: pub map: HashMap<String, Plain>,");
    assert_eq!(definition("far.|more"), "edited.rs: pub more: char,");
    assert_eq!(definition("far.|third"), "edited.rs: fn third<X>(&self, by: X) -> (Self::Out, X) {");
    assert_eq!(definition("Fresh::|made"), "fresh.rs: pub fn made(size: u8) -> Fresh {");
}

#[test]
fn hover_and_signature_help_show_what_another_open_file_declares() {
    let _lock = lock_indexer_test();
    let Some(mut project) = project() else { return };
    for (file, text) in OPEN {
        project.open(file, text);
    }
    let uses = "use crate::edited::{Far, Told, Tr, LIMIT};
use crate::fresh::{Emit, Fresh, Kind, Mode, More, Plain, Wrap};
pub fn typed(far: Far) {
    let mut made = Fresh::made(1);
    let part = made.part();
    let next = made.next();
    let inner = made.inner;
    let more = made.more();
    let third = far.third(1);
    let limit = LIMIT;
    let wrap = Wrap(made);
    let one = Kind::One(1);
    let bound = Emit::bind('c');
    let noted = Emit:: /* by the mode */ bind(1);
    let new = Plain { at: 1 };
    let told = Told(1, 'c');
}
";
    let mut hover = |mark: &str| project.hover_at("uses_refs.rs", uses, mark);
    let shown = |lines: &[&str], has_docs: bool| (lines.iter().map(|line| line.to_string()).collect::<Vec<_>>(), has_docs);
    assert_eq!(hover("made.|part()"), shown(&["app::fresh::Fresh", "pub fn part(&self) -> i8"], false));
    // Without documentation of its own a method has that of the trait.
    assert_eq!(hover("made.|next()"), shown(&["app::fresh::Fresh", "fn next(&mut self) -> Option<u16>"], true));
    assert_eq!(hover("made.|inner"), shown(&["app::fresh::Fresh", "pub inner: i64"], false));
    // The `impl` is for a type parameter.
    assert_eq!(hover("made.|more()").0[..2], ["T", "impl<T> More for T"]);
    assert_eq!(hover("far.|third"), shown(&["app::edited::Tr", "fn third<X>(&self, by: X) -> (Self::Out, X)"], false));
    assert_eq!(hover("= |LIMIT"), shown(&["app::edited", "pub const LIMIT: i32 = 1"], false));
    assert_eq!(hover("Kind::|One"), shown(&["app::fresh::Kind", "One(u8)"], false));
    assert_eq!(hover("Emit::|bind").0[1..], ["fn bind<T>(value: T) -> Self::Out<T>"]);
    assert_eq!(hover("mode */ |bind").0[1..], ["fn bind<T>(value: T) -> Self::Out<T>"]);

    let mut signature = |mark: &str| project.signature("uses_refs.rs", uses, mark);
    assert_eq!(signature("Fresh::made(|1)"), "fn made(size: u8) -> Fresh");
    assert_eq!(signature("far.third(|1)"), "fn third<X>(&self, by: X) -> (Self::Out, X)");
    assert_eq!(signature("Wrap(|made)"), "struct Wrap(Fresh)");
    assert_eq!(signature("Kind::One(|1)"), "enum Kind::One(u8)");
    assert_eq!(signature("Emit::bind(|'c')"), "fn bind<T>(value: T) -> Self::Out<T>");
    assert_eq!(signature("Plain { |at"), "pub struct Plain { pub at: u8, }");
    // The index has it at another line, with other fields.
    assert_eq!(signature("Told(|1"), "struct Told(i64, char)");
}

#[test]
fn what_a_function_and_its_type_are_called_is_told_apart() {
    let _lock = lock_indexer_test();
    let lib = "pub mod edited;\npub mod kept;\n";
    let mine = "use crate::edited::{Far, Named, Other, Tr};\npub fn bounded<T: Tr>(of: T) {\n    let first = of.first();\n}\n";
    let Some(mut project) = Project::new(&[("lib.rs", lib), ("edited.rs", text!("edited")), ("kept.rs", text!("kept")), ("mine.rs", "")]) else { return };
    // Also while no `mod` line leads to it.
    assert_eq!(project.types("mine.rs", mine), ["first: i8"]);
    let lib = "pub mod edited;\npub mod kept;\npub mod mine;\n";
    write(&project.src, "lib.rs", lib);
    write(&project.src, "mine.rs", mine);
    project.index_again();
    assert_eq!(project.types("mine.rs", mine), ["first: i8"]);
    // The bound that the index has is there no more.
    let without = mine.replace("<T: Tr>", "<T>");
    assert_eq!(project.types("mine.rs", &without), ["first: ?"]);
    assert_eq!(project.members("mine.rs", &without, "of.|first()"), ["into(as Into)", "try_into(as TryInto)"]);

    let named = "use crate::edited::{Far, Named, Other};
pub struct Own;
impl Own {
    pub fn named(&self) -> char {
        'c'
    }
}
impl Named for Own {
    fn named(&self) -> u16 {
        1
    }
    fn other(&self) -> u16 {
        let of_type = Self::named(self);
        let of_trait = <Self as Named>::named(self);
        let of_other = <Other>::named(&Other);
        let of_far = Far::named(&far());
        1
    }
}
fn far() -> Far {
    panic!()
}
";
    assert_eq!(project.types("mine.rs", named), ["of_type: char", "of_trait: u16", "of_other: f32", "of_far: u8"]);

    // Text that is being typed: traits above each other, and an `impl` that needs itself.
    project.open("edited.rs", "pub trait One: Two {\n    fn one(&self) -> u8;\n}\npub trait Two: One {\n    fn two(&self) -> u16;\n}\nimpl<T: One> Two for T {}\npub trait Turn<T = dyn Turn> {\n    fn turn(&self) -> Box<T>;\n}\npub trait Near<T = dyn crate::kept::Far> {}\n");
    project.open("kept.rs", "pub trait Far<T = dyn crate::edited::Near> {\n    fn far(&self) -> Box<T>;\n}\n");
    let round = "use crate::edited::{One, Two};\npub fn round<T: One>(of: T) {\n    let one = of.one();\n    let two = of.two();\n    let none = of.three();\n    let path = T::four(&of);\n    let known = One::five(&of);\n}\n";
    assert_eq!(project.types("mine.rs", round)[..2], ["one: u8", "two: u16"]);
    let turns = "use crate::{edited::Turn, kept::Far};\npub fn turns(turn: Box<dyn Turn>, far: impl Far) {\n    let next = turn.turn();\n    let again = next.turn();\n    let there = far.far();\n}\n";
    assert_eq!(project.types("mine.rs", turns).len(), 3);
    assert_eq!(project.members("mine.rs", round, "of.|one()"), ["one(as One)", "two(as Two)", "into(as Into)", "try_into(as TryInto)"]);
}

/// Uses that nobody edits.
const STILL: &str = "use crate::edited::{Far, Tr, LIMIT};
use crate::kept::Mine;
pub fn still(far: Far, mine: Mine) {
    let known = far.known;
    let limit = LIMIT;
    let first = far.first();
    let of_mine = mine.far.known;
    let out = mine.out();
    let gone = far.gone();
    let get = far.get();
}
";

#[test]
fn lines_that_were_not_edited_have_the_types_of_another_open_file() {
    let _lock = lock_indexer_test();
    let lib = "pub mod edited;\npub mod kept;\npub mod still;\n";
    let Some(mut project) = Project::new(&[("lib.rs", lib), ("edited.rs", text!("edited_before")), ("kept.rs", text!("kept")), ("still.rs", STILL)]) else { return };
    let before = ["known: u32", "limit: u16", "first: u8", "of_mine: u32", "out: u32", "gone: u8", "get: u16"];
    assert_eq!(project.types("still.rs", STILL), before);
    project.open("edited.rs", text!("edited"));
    assert_eq!(project.types("still.rs", STILL), ["known: i64", "limit: i32", "first: i8", "of_mine: i64", "out: u32", "gone: ?", "get: i16"]);
    assert_eq!(project.hover("still.rs", STILL, "limit"), "let limit: i32");
    let mut shown = |mark: &str| project.hover_at("still.rs", STILL, mark).0;
    assert_eq!(shown("far.|known;"), ["app::edited::Far", "pub known: i64"]);
    assert_eq!(shown("= |LIMIT"), ["app::edited", "pub const LIMIT: i32 = 1"]);
    assert_eq!(shown("far.|first()"), ["app::edited::Tr", "fn first(&self) -> i8"]);
    assert_eq!(shown("far.|get()"), ["app::edited::Far", "pub fn get(&self) -> i16"]);
    // Not what stands now where it was.
    assert_eq!(shown("far.|gone()"), ["fn gone(&self) -> u8"]);
    project.open("edited.rs", text!("edited_before"));
    assert_eq!(project.types("still.rs", STILL), before);
}
