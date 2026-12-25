/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Of several implementations of a trait whose heads fit a type, the one whose bounds hold tells an associated type (issue #178). `[V]` has
//! two of `Join`: for the separator `&str` and, when `V` is a `Borrow<[T]>`, for `&T`. The second one fits a `&str` by its head.

use super::open_project::Project;
use super::*;

/// The same for a trait of the crate.
const GIVE: &str = "pub trait Give<By> {
    type Out;
    fn give(&self, by: By) -> Self::Out;
}
impl<'a, T: Clone, V: AsRef<[T]>> Give<&'a T> for [V] {
    type Out = Vec<T>;
    fn give(&self, by: &'a T) -> Vec<T> {
        vec![by.clone()]
    }
}
impl<'a, S: AsRef<str>> Give<&'a str> for [S] {
    type Out = String;
    fn give(&self, by: &'a str) -> String {
        by.to_string()
    }
}
";
const LIB: &str = "pub mod give;\npub mod items;\n";
const JOINED: &str = "
pub fn joined(names: Vec<String>, words: Vec<&str>, lists: Vec<Vec<u8>>) {
    let names_by = names.join(\", \");
    let words_by = words.join(\", \");
    let array_by = [\"a\", \"b\"].join(\", \");
    let mapped_by = names.iter().map(|name| name.to_uppercase()).collect::<Vec<_>>().join(\", \");
    let lists_by = lists.join(&0);
    let lists_by_list = lists.join(&[0u8, 1][..]);
    let all_names = names.concat();
    let all_words = words.concat();
    let all_lists = lists.concat();
}
";
const GIVEN: &str = "
pub fn given(names: Vec<String>, words: Vec<&str>, lists: Vec<Vec<u8>>) {
    let names_by = names[..].give(\", \");
    let words_by = words[..].give(\", \");
    let lists_by = lists[..].give(&0);
}
";

#[test]
fn join_and_concat_have_the_type_of_the_implementation_for_the_items() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new(&[("lib.rs", LIB), ("give.rs", GIVE), ("items.rs", "")]) else { return };
    let expected = [
        "names_by: String",
        "words_by: String",
        "array_by: String",
        "mapped_by: String",
        "lists_by: Vec<u8>",
        "lists_by_list: Vec<u8>",
        "all_names: String",
        "all_words: String",
        "all_lists: Vec<u8>",
    ];
    assert_eq!(project.types("items.rs", JOINED), expected);
}

#[test]
fn an_own_trait_goes_by_the_bounds_too() {
    let _lock = lock_indexer_test();
    let Some(mut project) = Project::new(&[("lib.rs", LIB), ("give.rs", GIVE), ("items.rs", "")]) else { return };
    let expected = ["names_by: String", "words_by: String", "lists_by: Vec<u8>"];
    // Those of the index.
    assert_eq!(project.types("items.rs", &format!("use crate::give::Give;\n{GIVEN}")), expected);
    // Those that are typed with the code, and in another file.
    assert_eq!(project.types("items.rs", &format!("{GIVE}{GIVEN}")), expected);
    project.open("give.rs", &GIVE.replace("Give", "Hand"));
    assert_eq!(project.types("items.rs", &format!("use crate::give::Hand;\n{GIVEN}")), expected);
}
