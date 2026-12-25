/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A macro that no code calls: only its text tells what the names in its body are.

use super::edited_questions_tests::Edited;
use super::lock_indexer_test;

#[test]
fn the_variables_in_the_body_of_an_unused_macro() {
    let _lock = lock_indexer_test();
    let text = "pub fn made() -> u8 {
    1
}
pub struct Config {
    pub made: u8,
}
macro_rules! unused {
    ($given:expr) => {{
        let first = made();
        if let Some(made) = Some(made()) && made > 1 {}
        let Config { made } = if first > 1 { Config { made: made() } } else { Config { made: 2 } };
        let next = |made: u8, r#first| made + first;
        for made in [made] {}
        match made {
            made if made > 1 => made,
            Some(made) => Config { made },
        }
    }};
    (behind) => {{
        for made in [1] {}
        if let Some(made) = Some(1) {}
        let next = [1].map(|made| made);
        match 1 {
            made => {}
        }
        made()
    }};
    (conditional) => {{
        #[cfg(unknown)]
        elsewhere::made();
    }};
}
";
    let Some(mut e) = Edited::with("ridx_unused_macro", text) else { return };
    let lib = e.lib.clone();
    let as_function = text
        .replace("pub fn made()", "pub fn build()")
        .replace("first = made()", "first = build()")
        .replace("Some(made())", "Some(build())")
        .replace("made: made()", "made: build()")
        .replace("        made()\n", "        build()\n");
    assert_eq!(e.renamed(&lib, "pub fn ma|de", "build")[&lib], as_function);
    let as_field =
        text.replace("pub made: u8", "pub size: u8").replace("made: made()", "size: made()").replace("made: 2", "size: 2").replace("Config { made }", "Config { size: made }");
    assert_eq!(e.renamed(&lib, "pub ma|de: u8", "size")[&lib], as_field);
}
