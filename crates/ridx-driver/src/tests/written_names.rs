/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether a reference has the name of its target or one that a `use … as` gives it (issue #116).

use super::import_groups::index_of;
use ridx_format::Written;

const CODE: &str = "pub mod store {
    pub struct Record(pub u8);
    pub enum Kind { Made }
    pub type Short = Kind;
    pub fn make() -> Record { Record(1) }
    pub trait Walk { fn walk(&self) {} }
}
use store::Record as Item;
use store::Kind::{self as Sort, Made as Done};
use store::{make as build, Walk as Go};
use store as shop;
macro_rules! twice { ($e:expr) => { $e } }
use twice as two;
impl Go for Item {}
#[derive(Clone)]
pub struct Named { pub item: u8 }
pub fn all(item: Item, named: Named) -> Sort {
    let made: shop::Record = build();
    let Item(small) = two!(r#build());
    item.walk();
    let _ = (store::Short::Made, Sort::Made, r#item, r#store::r#make(), named.clone().item);
    for each in vec![made] { let _ = each; }
    let _: Option<u8> = (|| { Some(Some(small)?) })();
    Done
}
";

#[test]
fn a_reference_says_how_its_target_is_written() {
    let reader = index_of("written_names", CODE);
    let lines: Vec<&str> = CODE.lines().collect();
    let mut found = Vec::new();
    for r in reader.references() {
        let (span, path) = (r.span(), reader.get_str(r.target_path_offset()));
        let line = lines[span.start_line() as usize - 1];
        let text = if span.start_line() == span.end_line() { &line[span.start_col() as usize - 1..span.end_col() as usize - 1] } else { "" };
        match r.written() {
            Written::Name => assert!(text.trim_start_matches("r#") == path.rsplit("::").next().unwrap(), "{line}: {text} for {path}"),
            Written::OtherName => found.push((span.start_line(), text, path)),
            Written::Unknown => assert!(["", "self", "Self", "crate", "Short"].contains(&text) || r.is_macro_expansion(), "{line}: {text} for {path}"),
        }
    }
    found.sort_unstable();
    found.dedup();
    let expected = [
        (14, "Go", "store::Walk"),
        (14, "Item", "store::Record"),
        (17, "Item", "store::Record"),
        (17, "Sort", "store::Kind"),
        (18, "build", "store::make"),
        (18, "shop", "store"),
        (19, "Item", "store::Record"),
        (19, "r#build", "store::make"),
        (19, "two", "twice"),
        (21, "Sort", "store::Kind"),
        (24, "Done", "store::Kind::Made"),
    ];
    assert_eq!(found, expected);
}
