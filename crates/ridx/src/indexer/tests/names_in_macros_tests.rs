/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in the bodies of macros (issue #148): uses of what they stand for in the code of the calls, in the crate of the macro and in others.

use super::edited_questions_tests::{Edited, BROKEN};
use super::lock_indexer_test;
use ridx_format::raw_names;
use serde_json::json;
use std::path::PathBuf;

const ONE: &str = "#[macro_use]
mod macros;
pub mod tools;

pub const CEILING: u8 = 9;
pub struct Limit(pub u8);
pub enum Speed {
    Fast,
    Slow { delay: u8 },
}
pub struct Spare {
    pub amount: u8,
    pub speed: Speed,
}
pub trait Wide {
    type Unit;
    const WIDTH: u8;
    fn measure(&self) -> u8;
}

macro_rules! limits {
    ($($name:ident),*) => {
        $(pub fn $name() -> Limit {
            Limit(CEILING)
        })*
    };
}
limits!(low, high);

macro_rules! widths {
    ($($t:ty),*) => {
        $(impl Wide for $t {
            type Unit = u8;
            const WIDTH: u8 = 1;
            fn measure(&self) -> u8 {
                <Self as Wide>::WIDTH
            }
        })*
    };
}
widths!(u8, Limit);

macro_rules! amount_of {
    ($spare:expr) => {
        match $spare {
            Spare { amount: taken, speed: Speed::Fast } => taken,
            Spare { speed: Speed::Slow { delay: spent }, .. } => $crate::tools::grown(spent),
        }
    };
    (unused $spare:expr) => {
        $crate::tools::grown(CEILING) + low().0
    };
}

macro_rules! ids {
    ($($name:ident),*) => {
        $(pub struct $name {
            inner: u8,
        }
        impl $name {
            pub fn raw(&self) -> u8 {
                self.inner
            }
            pub fn begin(inner: u8) -> Self {
                Self { inner }
            }
        })*
    };
}
ids!(User, Post);

pub struct Text<'text, Kept>(pub &'text str, pub Kept);

macro_rules! halves {
    () => {
        pub fn parts(&self) -> (&'part str, &Held) {
            (self.0, &self.1)
        }
    };
}
impl<'part, Held> Text<'part, Held> {
    halves!();
}

pub fn total(spare: Spare) -> u8 {
    let step = 2;
    macro_rules! next {
        ($x:expr) => {
            $x + step
        };
    }
    let text = Text(\"a\", low());
    next!(amount_of!(spare)) + twice!(User::begin(1).raw()) + text.parts().1.measure() + high().0 + Post::begin(2).raw()
}

macro_rules! linked {
    ($name:tt) => {
        extern \"C\" {
            pub fn $name(value: i32) -> i32;
        }
        pub fn positive(value: i32) -> bool {
            unsafe { $name(value) == value }
        }
    };
}
linked!(abs);

extern \"C\" {
    pub fn labs(value: i64) -> i64;
}
";
const MACROS: &str = "macro_rules! twice {
    ($x:expr) => {
        $crate::tools::grown($x) * 2
    };
}

#[macro_export]
macro_rules! shown {
    ($x:expr) => {{
        use $crate::Wide as _;
        let size = $x.measure();
        format!(\"{size} of {}\", $crate::tools::made(1).0)
    }};
    (all $x:expr) => {
        [$crate::shown!($x), String::new()]
    };
}
";
const TOOLS: &str = "pub fn grown(level: u8) -> u8 {
    level + 1
}

pub fn made(level: u8) -> crate::Limit {
    crate::Limit(level)
}
";
const TWO: &str = "macro_rules! pick {
    ($m:ident) => {
        $m::choose()
    };
}

macro_rules! unused {
    ($x:expr) => {
        $x.alone() + single()
    };
    (conditional) => {
        #[cfg(all())]
        single();
    };
}

pub mod left {
    pub fn choose() -> u8 {
        1
    }
}

pub mod right {
    pub fn choose() -> u8 {
        2
    }
}

pub struct Many;

impl Many {
    pub fn alone(&self) -> u8 {
        1
    }
}

pub fn single() -> u8 {
    3
}

fn main() {
    println!(\"{} {:?} {}\", one::shown!(one::low()), one::shown!(all one::high()), pick!(left) + pick!(right) + Many.alone() + single());
    println!(\"{} {} {}\", unsafe { one::abs(-1) }, unsafe { one::labs(-1) }, one::positive(1));
}
";

fn workspace(name: &str) -> Option<Edited> {
    let package = |name: &str, rest: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{rest}");
    let (one, two) = (package("one", ""), package("two", "[dependencies]\none = { path = \"../one\" }\n"));
    let files = [
        ("Cargo.toml", "[workspace]\nmembers = [\"one\", \"two\"]\nresolver = \"2\"\n"),
        ("one/Cargo.toml", &one),
        ("two/Cargo.toml", &two),
        ("one/src/lib.rs", ONE),
        ("two/src/main.rs", TWO),
        ("one/src/macros.rs", MACROS),
        ("one/src/tools.rs", TOOLS),
    ];
    Edited::of_files(name, &files)
}

/// The places of the word `name` in `text`, which can be a lifetime.
fn words(text: &str, name: &str) -> Vec<usize> {
    match name.strip_prefix('\'') {
        Some(_) => text.match_indices(name).map(|(at, _)| at).collect(),
        None => raw_names::places(text, name).map(|place| place.start).collect(),
    }
}

/// Each name stands for one thing in the whole workspace: a rename at any of its places changes all of them.
#[test]
fn a_rename_changes_the_bodies_of_macros() {
    let _lock = lock_indexer_test();
    let Some(mut e) = workspace("ridx_names_in_macros") else { return };
    let names = [
        ("CEILING", "TOP"),
        ("Limit", "Most"),
        ("Speed", "Pace"),
        ("Fast", "Quick"),
        ("Slow", "Late"),
        ("delay", "wait"),
        ("Spare", "Rest"),
        ("amount", "count"),
        ("speed", "pace"),
        ("Wide", "Broad"),
        ("Unit", "Part"),
        ("WIDTH", "SPAN"),
        ("measure", "span"),
        ("low", "least"),
        ("widths", "spans"),
        ("taken", "got"),
        ("grown", "raised"),
        ("raw", "bare"),
        ("begin", "start"),
        ("spent", "used"),
        ("parts", "both"),
        ("'part", "'of"),
        ("Held", "Kind"),
        ("step", "by"),
        ("twice", "double"),
        ("shown", "seen"),
        ("made", "built"),
        ("size", "width"),
        ("single", "sole"),
        ("abs", "size_of"),
        ("labs", "long_size_of"),
        ("positive", "is_positive"),
    ];
    for state in ["closed", "open", "moved", "edited"] {
        let files: Vec<(PathBuf, String)> = e.texts.clone().into_iter().collect();
        for (file, text) in &files {
            let text = match state {
                "moved" => format!("// A line more.\n{text}"),
                "edited" => text.lines().map(|line| format!("{line} //\n")).collect::<String>() + BROKEN,
                _ => text.clone(),
            };
            // All that is edited in the last state are the files with macros.
            if state != "closed" && (state != "edited" || !text.contains("fn main") && !text.contains("fn made")) {
                e.edit(file, &text);
            }
        }
        for (name, new_name) in names {
            let texts = e.texts.clone();
            let expected = |text: &str| {
                let mut text = text.to_string();
                words(&text, name).into_iter().rev().for_each(|at| text.replace_range(at..at + name.len(), new_name));
                text
            };
            for (file, text) in &texts {
                for at in words(text, name) {
                    let place = format!("{state}: {name} in line {} of {}", text[..at].matches('\n').count() + 1, file.display());
                    let answer = e.ask_at("textDocument/rename", file, at, json!({ "newName": new_name }));
                    let after = e.after(&answer).unwrap_or_else(|| panic!("{place}: {answer}"));
                    for (other, now) in after {
                        let expected = expected(&texts[&other]);
                        let lines = now.lines().zip(expected.lines()).filter(|(now, expected)| now != expected).collect::<Vec<_>>();
                        assert!(now == expected, "{place}: {lines:#?}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_field_that_the_body_of_a_macro_declares() {
    let _lock = lock_indexer_test();
    let Some(mut e) = workspace("ridx_field_in_macro") else { return };
    let lib = e.lib.clone();
    let as_field = ONE.replace("            inner: u8,", "            depth: u8,").replace("self.inner", "self.depth").replace("Self { inner }", "Self { depth: inner }");
    for mark in ["            in|ner: u8,", "self.in|ner"] {
        assert_eq!(e.renamed(&lib, mark, "depth")[&lib], as_field, "{mark}");
    }
    // The parameter is the value of the field.
    let as_parameter = ONE.replace("begin(inner: u8)", "begin(depth: u8)").replace("Self { inner }", "Self { inner: depth }");
    assert_eq!(e.renamed(&lib, "begin(in|ner: u8)", "depth")[&lib], as_parameter);
}

#[test]
fn the_references_have_the_bodies_of_macros() {
    let _lock = lock_indexer_test();
    let Some(mut e) = workspace("ridx_references_in_macros") else { return };
    let (lib, main) = (e.lib.clone(), e.shapes.clone());
    let macros = lib.with_file_name("macros.rs");
    let uses = |e: &mut Edited, file: &PathBuf, mark: &str, name: &str| {
        let found = e.ask("textDocument/references", file, mark, json!({ "context": { "includeDeclaration": true } }))["result"].clone();
        e.lines(&found, file, name)
    };
    // From the declaration, a use in the body of a macro, one in a part that no call takes, and one in the macro of another file.
    let grown = ["lib:47", "lib:51", "macros:3", "tools:1"];
    for (file, mark) in [(&lib, "$crate::tools::gro|wn(spent)"), (&lib, "$crate::tools::gro|wn(CEILING)"), (&macros, "$crate::tools::gro|wn($x)")] {
        assert_eq!(uses(&mut e, file, mark, "grown"), grown, "{mark}");
    }
    // An item of a trait is declared in the body for each type, and used through each.
    assert_eq!(uses(&mut e, &lib, "fn meas|ure(&self) -> u8;", "measure"), ["lib:18", "lib:35", "lib:93", "macros:11"]);
    let highlights = e.ask("textDocument/documentHighlight", &macros, "$x.meas|ure()", json!({}))["result"].clone();
    assert_eq!(e.lines(&highlights, &macros, "measure"), ["macros:11"]);
    // Both calls give the body another module.
    assert_eq!(uses(&mut e, &main, "pub mod left {\n    pub fn cho|ose()", "choose"), ["main:3", "main:18"]);

    // A name in a body leads to what it stands for.
    for (file, mark, target) in [
        (&lib, "<Self as Wi|de>::WIDTH", "lib:15"),
        (&lib, "            Lim|it(CEILING)", "lib:6"),
        (&lib, "Limit(CEI|LING)", "lib:5"),
        (&lib, "speed: Speed::Fa|st }", "lib:8"),
        (&lib, "$x + st|ep", "lib:86"),
        (&macros, "$crate::tools::ma|de(1)", "tools:5"),
        (&macros, "{si|ze} of", "macros:11"),
    ] {
        let found = e.ask("textDocument/definition", file, mark, json!({}))["result"].clone();
        let found = if found.is_array() { found[0].clone() } else { found };
        let of = crate::lsp::protocol::uri_to_path(found["uri"].as_str().unwrap_or_else(|| panic!("{mark}: {found}")));
        let stem = std::path::Path::new(&of).file_stem().unwrap().to_str().unwrap().to_string();
        assert_eq!(format!("{stem}:{}", found["range"]["start"]["line"].as_u64().unwrap() + 1), target, "{mark}");
    }
}

#[test]
fn a_name_that_stands_for_several_things_is_not_renamed() {
    let _lock = lock_indexer_test();
    let Some(mut e) = workspace("ridx_refused_in_macros") else { return };
    let main = e.shapes.clone();
    for (mark, message) in [
        ("pub mod left {\n    pub fn cho|ose()", "Cannot rename 'choose': the name in the body of a macro, line 3 of "),
        ("$m::cho|ose()", "Cannot rename 'choose': the name in the body of a macro, line 3 of "),
        // The type before the dot is up to a call, and there is none.
        ("pub fn al|one(&self)", "Cannot tell whether `alone` in line 9 of "),
        ("Many.al|one()", "Cannot tell whether `alone` in line 9 of "),
    ] {
        let answer = e.ask("textDocument/rename", &main, mark, json!({ "newName": "other" }));
        let found = answer["error"]["message"].as_str().unwrap_or_else(|| panic!("{mark}: {answer}"));
        assert!(found.starts_with(message), "{mark}: {found}");
    }
}
