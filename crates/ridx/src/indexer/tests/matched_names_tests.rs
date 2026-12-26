/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A rename of a type that a macro matches as it is written: the macro and its calls go by one name (issue #190).

use super::lock_indexer_test;
use super::new_item_tests::with_name;
use super::uses_left_out_tests::project;
use serde_json::json;

const LIB: &str = "macro_rules! paint {
    ($name:ident «Color»::$color:ident) => {
        pub fn $name() -> «Color» {
            «Color»::$color
        }
    };
    ($name:ident by $of:ident) => {
        pub fn $name(_: $of) {}
    };
}
pub mod other;
pub enum «Color» {
    Black,
    Red,
}
paint!(black «Color»::Black);
paint!(red «Color»::Red);
paint!(mix by «Color»);
#[cfg(elsewhere)]
paint!(far «Color»::Red);
";
const OTHER: &str = "use crate::«Color» as Shade;
pub enum Color {}
paint!(mix by Color);
paint!(two by Shade);
";

#[test]
fn a_rename_changes_what_a_macro_matches() {
    let _lock = lock_indexer_test();
    let Some((mut e, files)) = project("ridx_matched_names", &[("src/lib.rs", LIB), ("src/other.rs", OTHER)]) else { return };
    let text = with_name(LIB, "", "");
    for mark in ["pub enum |Color", "-> |Color {", "|Color::Black", "by |Color);"] {
        let at = text.find(&mark.replace('|', "")).unwrap() + mark.find('|').unwrap();
        let answer = e.ask_at("textDocument/rename", &files[0].0, at, json!({ "newName": "Paint" }));
        let renamed = e.after(&answer).unwrap_or_else(|| panic!("{mark}: {answer}"));
        for (file, code) in &files {
            assert_eq!(renamed[file], with_name(code, "Color", "Paint"), "{mark}: {file:?}");
        }
    }
}

const WALK: &str = "pub mod steps;
macro_rules! walks {
    ($name:ident { $($items:tt)* }) => {
        macro_rules! $name {
            () => {};
        }
        pub trait $name {
            $($items)*
        }
    };
}
walks!(Walk { type «Step»; });
";
const STEPS: &str = "use crate::Walk;
impl Walk for u8 {
    type «Step» = u8;
}
";
const NEW_STEPS: &str = "pub struct Fresh;
impl Walk for Fresh {
    type «Step» = u16;
}
pub fn step() -> <Fresh as Walk>::«Step» {
    2
}
";

/// The path of the trait is that of a macro, too.
#[test]
fn an_item_of_a_trait_that_has_the_name_of_a_macro() {
    let _lock = lock_indexer_test();
    let Some((mut e, files)) = project("ridx_trait_and_macro", &[("src/lib.rs", WALK), ("src/steps.rs", STEPS)]) else { return };
    let (lib, steps, edited) = (&files[0].0, &files[1].0, format!("{STEPS}{NEW_STEPS}"));
    e.edit(steps, &with_name(&edited, "", ""));
    for (file, mark) in [(lib, "type |Step;"), (steps, "type |Step = u8"), (steps, "type |Step = u16"), (steps, "Walk>::|Step")] {
        let answer = e.ask("textDocument/rename", file, mark, json!({ "newName": "Pace" }));
        let renamed = e.after(&answer).unwrap_or_else(|| panic!("{mark}: {answer}"));
        assert_eq!((&*renamed[lib], &*renamed[steps]), (&*with_name(WALK, "Step", "Pace"), &*with_name(&edited, "Step", "Pace")), "{mark}");
    }
}
