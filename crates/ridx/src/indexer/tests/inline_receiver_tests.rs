/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `Inline into all callers` on a method called on what is more than a name: a path, a struct literal, a chain.

use super::failed_build_tests::{index_opts, write};
use super::lsp_server::Server;
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::lsp::editing::action_inline_callers_transform::rewrite_self_to_this;
use crate::lsp::editing::tests::code_action_assists_tests::assert_rustc_compiles;
use ridx_test_support::apply_text_edits;

const LIB: &str = r#"pub enum Which {
    First,
    Third { size: u8 },
}

impl Which {
    fn size(&self) -> u8 {
        match self {
            Which::First => 1,
            Which::Third { size } => *size,
        }
    }

    pub fn same(&self) -> &Self {
        self
    }
}

pub mod limits {
    pub const LIMIT: super::Which = super::Which::First;
}

fn made() -> u8 {
    2
}

pub fn sizes(which: &Which) -> u8 {
    let all = [
        Which::First.size() + Which::Third { size: 3 }.size(),
        limits::LIMIT.size(),
        crate::Which::Third { size: made() }.size(),
        (Which::First).size(),
        which.same().size(),
        // The first one.
        Which::First // of three
            .size(),
        !Which::First.size(),
    ];
    if Which::First.size() > 1 || (0..Which::First.size()).len() > 1 {
        return match limits::LIMIT.size() {
            1 => vec![0, Which::Third { size: made() }.size()][1],
            _ => all[0],
        };
    }
    println!("{} {}", Which::First.size(), which.size());
    all.len() as u8
}
"#;

#[test]
fn a_method_is_inlined_with_all_of_what_it_is_called_on() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_inline_receivers");
    let (root, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&root, "Cargo.toml", "[package]\nname = \"which\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&root, "src/lib.rs", LIB);
    try_run_indexing(index_opts(&root, &cas, &driver)).expect("index");
    let mut server = Server::start(&root);
    let uri = server.open(&root.join("src/lib.rs"));

    let line = LIB.lines().position(|line| line.contains("fn size")).unwrap() as u32;
    let actions = server.code_actions(&uri, line, 8);
    let action = actions.iter().find(|a| a["title"] == "Inline into all callers").unwrap_or_else(|| panic!("not offered: {actions:?}"));
    let edits = action["edit"]["changes"][uri.as_str()].as_array().or_else(|| action["edit"]["documentChanges"][0]["edits"].as_array()).unwrap();
    let inlined = apply_text_edits(LIB, edits);
    assert_rustc_compiles(&inlined, "Inline into all callers");
    assert!(!inlined.contains(".size()"), "{inlined}");
    // The receiver is bound whole, a literal in the scrutinee of a `match` in parentheses.
    for bound in ["let this = &Which::First;", "let this = &Which::Third { size: 3 };", "let this = &limits::LIMIT;", "match &(crate::Which::Third { size: made() }) { this =>"] {
        assert!(inlined.contains(bound), "no `{bound}` in\n{inlined}");
    }
}

#[test]
fn self_is_renamed_where_it_stands_by_itself() {
    let body = "for i in 0..self.n { x.self_y(self) }";
    assert_eq!(rewrite_self_to_this(body, body), "for i in 0..this.n { x.self_y(this) }");
}
