/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

/// `text` with an import written for the place of the `|` in it, `None` when there is no place for one.
fn written(text: &str) -> Option<String> {
    let cursor = text.find('|').expect("a cursor");
    let text = text.replacen('|', "", 1);
    let edit = UsePlace::at(&text, cursor)?.edit("x::Y");
    assert_eq!((&edit["range"]["start"], &edit["range"]["start"]["character"]), (&edit["range"]["end"], &json!(0)));
    let line = edit["range"]["start"]["line"].as_u64().unwrap() as usize;
    let at: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
    Some(format!("{}{}{}", &text[..at], edit["newText"].as_str().unwrap(), &text[at..]))
}

#[test]
fn an_import_goes_below_the_license_and_the_docs_of_a_file() {
    let license = "/*\n * A license\n\n * of four lines */\n";
    for (text, line) in [
        (format!("{license}\nfn main() {{}}\n"), 5),
        (format!("// typed on top\n{license}\nuse std::fmt;\n// and\nuse std::io;\n\nfn main() {{}}\n"), 9),
        // An import above these docs would not compile.
        (format!("{license}\n//! Docs.\nfn main() {{}}\n"), 6),
        (format!("{license}/*! Docs\n of the file */\nfn main() {{}}\n"), 6),
        ("#!/usr/bin/env run\n#![allow(unused)]\nfn main() {}\n".to_string(), 2),
        // The comment of the first item stays with it.
        ("// Starts.\nfn main() {}\n".to_string(), 0),
        ("use std::fmt;\n/* The start. */\nfn main() {}\n".to_string(), 1),
        ("\n\nfn main() {}\n".to_string(), 2),
    ] {
        assert_eq!(UsePlace::at(&text, text.len()).map(|place| place.line), Some(line), "{text}");
    }
}

#[test]
fn an_import_goes_into_no_attribute_comment_or_item_of_several_lines() {
    for (text, line) in [
        ("#![warn(\n    clippy::all, // [\n    missing_docs,\n)]\nfn main() {}\n", Some(4)),
        ("#![doc = \")]\"]\n#![allow(\n    unused,\n)]\n\nfn main() {}\n", Some(5)),
        ("/*! Docs /* nested */\n of the file */\nfn main() {}\n", Some(2)),
        ("use a::B; /* It goes\n on. */\nfn main() {}\n", Some(2)),
        // What stands behind a comment or an import on its line is an item too.
        ("/* The start. */ fn main() {\n    use a::B;\n}\n", Some(0)),
        ("use a::B; fn main() {\n}\n", Some(0)),
        ("use a::A;\nuse a::B; fn main() {\n}\n", Some(1)),
        ("/*! Docs */ fn main() {\n}\n", None),
        // The attributes and the visibility of an import are parts of it.
        ("#[cfg(unix)]\nuse a::Unix;\npub(crate) use a::{\n    b, // };\n    c,\n};\nfn main() {}\n", Some(6)),
        ("use a::B;\n#[cfg(test)]\nmod tests {\n    use b::C;\n}\nuse c::D;\n", Some(1)),
        // An import that is being typed ends where its tree does.
        ("use std::fm\nuse std::io;\nfn main() {}\n", Some(2)),
        ("use std::\nfn main() {}\n", Some(1)),
        ("use a::B;\nuse std::fm\nlazy! {\n}\n", Some(1)),
    ] {
        assert_eq!(UsePlace::at(text, text.len()).map(|place| place.line), line, "{text}");
    }
}

#[test]
fn an_import_of_an_inline_module_goes_into_it() {
    for (text, with_import) in [
        ("mod a {\n    fn f() {\n        |\n    }\n}\n", "mod a {\n    use x::Y;\n    fn f() {\n        \n    }\n}\n"),
        ("mod a {\n  use b::C;\n  // f\n  fn f() { | }\n}\n", "mod a {\n  use b::C;\n  use x::Y;\n  // f\n  fn f() {  }\n}\n"),
        (
            "mod a {\n    #![allow(\n        unused\n    )]\n    //! Docs.\n    fn f() { | }\n}\n",
            "mod a {\n    #![allow(\n        unused\n    )]\n    //! Docs.\n    use x::Y;\n    fn f() {  }\n}\n",
        ),
        // A brace in a string opens nothing.
        ("mod a {\n    const OPEN: &str = \"mod b {\";\n    fn f() { | }\n}\n", "mod a {\n    use x::Y;\n    const OPEN: &str = \"mod b {\";\n    fn f() {  }\n}\n"),
        (
            "mod a {\n    mod b {\n        use c::D;\n        fn f() { | }\n    }\n}\n",
            "mod a {\n    mod b {\n        use c::D;\n        use x::Y;\n        fn f() {  }\n    }\n}\n",
        ),
        ("mod a {\n    mod b {|\n    }\n}\n", "mod a {\n    mod b {\n        use x::Y;\n    }\n}\n"),
        ("mod a {\n    use b::C;\n}\nfn f() { | }\n", "use x::Y;\nmod a {\n    use b::C;\n}\nfn f() {  }\n"),
        // The module is not closed yet.
        ("use b::C;\nmod a {\n    fn f() { |\n", "use b::C;\nmod a {\n    use x::Y;\n    fn f() { \n"),
    ] {
        assert_eq!(written(text).as_deref(), Some(with_import), "{text}");
    }
    assert_eq!(written("mod a { fn f() { | } }\n"), None, "the next line is not in the module");
}
