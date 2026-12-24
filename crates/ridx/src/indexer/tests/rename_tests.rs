/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A rename changes all that names the item, and nothing else of that name.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::{place, Server};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::editing::tests::code_action_assists_tests::assert_rustc_compiles;
use ridx_test_support::apply_text_edits;
use serde_json::json;

/// `§` is the item, `Product` another one.
const LIB: &str = "pub struct §<I> {
    inner: I,
}

impl<I: Iterator> §<I> {
    pub fn total<P>(self) -> P
    where
        P: std::iter::Product<I::Item>,
    {
        self.inner.product()
    }
}

pub mod traits {
    pub trait Product {
        fn by(&self) -> u8;
    }
    pub fn all<T: Product>(one: &T, other: &dyn Product) -> u8 {
        one.by() + other.by()
    }
}

#[cfg(not(any()))]
pub mod counted {
    pub struct Product;
    pub fn made() -> Product {
        Product
    }
}

// The index has none of the next two.
#[cfg(any())]
pub fn left_out(of: §<u8>) {}

#[macro_export]
macro_rules! product_of {
    ($inner:expr) => {
        $crate::§<_>::from($inner)
    };
}
";

#[test]
fn other_items_of_the_name_stay() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_rename_same_name");
    let (root, text) = (dir.0.canonicalize().unwrap().join("ws"), LIB.replace('§', "Product"));
    write(&root, "Cargo.toml", "[package]\nname = \"same\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&root, "src/lib.rs", &text);
    try_run_indexing(index_opts(&root, &dir.0.join("cas"), &driver)).expect("index");
    let mut server = Server::start(&root);
    let uri = server.open(&root.join("src/lib.rs"));
    let mut renamed = |mark: &str| {
        let (line, character) = place(&text, mark);
        let params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character }, "newName": "Times" });
        let answer = server.send(json!({ "method": "textDocument/rename", "params": params }));
        let edits = answer["result"]["changes"][uri.as_str()].as_array().unwrap_or_else(|| panic!("{mark}: {answer}"));
        apply_text_edits(&text, edits)
    };
    for mark in ["pub struct Pro|duct<I>", "Iterator> Pro|duct<I>"] {
        let renamed = renamed(mark);
        assert_eq!(renamed, LIB.replace('§', "Times"), "{mark}");
        assert_rustc_compiles(&renamed, mark);
    }
    // The other ones, each by itself, in what the index has.
    let indexed = |text: &str| text.split("// The index has none").next().unwrap().to_string();
    let trait_renamed = text.replace("trait Product", "trait Times").replace("<T: Product>", "<T: Times>").replace("dyn Product", "dyn Times");
    assert_eq!(indexed(&renamed("pub trait Pro|duct")), indexed(&trait_renamed));
    let counted = "pub struct Product;\n    pub fn made() -> Product {\n        Product\n";
    assert_eq!(indexed(&renamed("-> Pro|duct {")), indexed(&text.replace(counted, &counted.replace("Product", "Times"))));
}
