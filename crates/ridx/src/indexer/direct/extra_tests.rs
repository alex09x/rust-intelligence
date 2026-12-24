/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::super::super::after_cargo::{record, Told};
use super::super::tests::*;
use super::*;
use std::time::SystemTime;
use UnitOutcome::*;

const EDITED: &str = "// Edited.\npub fn h() -> u32 {\n    b::g()\n}\n";

/// `b` as only `c` has it, with a feature.
fn ws(dir: &tempfile::TempDir) -> Ws {
    let mut ws = Ws::new(dir.path());
    ws.put_beside("b");
    ws.builder(&["a", "b", "c"]);
    ws
}

/// The text of `b` with another body.
fn body(n: u32) -> String {
    format!("pub fn g() -> u32 {{\n    a::f() + {n}\n}}\n")
}

/// Each save of such a library ran the builder, for the targets that are compiled against it.
#[test]
fn test_a_library_beside_the_index_is_compiled_when_its_users_need_it() {
    let dir = tempfile::tempdir().unwrap();
    let ws = ws(&dir);
    // No shard says where its functions stand, so nothing is compiled for a body.
    ws.edit("b", &body(1));
    let (compiled, outcomes) = ws.run();
    assert_eq!((compiled.len(), outcomes["b"], outcomes["c"]), (0, Skipped, Skipped), "{compiled:?}");
    assert_eq!(ws.run().1.len(), 0, "the text is known");
    // The library is of the text before.
    assert_eq!(ws.saved("c", EDITED), ["b", "c libb"]);
    assert_eq!(ws.saved("c", C), ["c libb libc"]);
    assert_eq!(ws.saved("b", &format!("{B}pub fn added() {{}}\n")), ["b libb libc", "c libb libc"], "`c` may use what it has now");
    assert_eq!(ws.saved("a", "pub fn f() -> u64 {\n    1\n}\n"), ["a libb libc", "b liba libb libc", "c liba libb libc"]);
    assert_eq!(ws.saved("a", "pub fn f() -> u64 {\n    2\n}\n"), ["a liba libb libc"]);
    assert_eq!(ws.saved("c", EDITED), ["b liba libb libc", "c liba libb libc"], "`b` was compiled against the `a` before");
}

#[test]
fn test_a_library_beside_the_index_with_errors_is_tried_until_they_are_mended() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = ws(&dir);
    for ends in [BuiltWithErrors, LeftOut] {
        ws.ends.insert("b", ends);
        ws.edit("b", B_WITH_ERROR);
        // An error in a body is seen by the compiler alone, and nothing asks for the library yet.
        let (_, outcomes) = ws.run();
        assert_eq!(outcomes["c"], Skipped);
        ws.edit("b", &format!("{B_WITH_ERROR}pub fn added() {{}}\n"));
        let (compiled, outcomes) = ws.run();
        assert_eq!((compiled.len(), outcomes["b"], outcomes["c"]), (1, ends, Skipped), "{compiled:?}");
        ws.edit("c", EDITED);
        assert_ne!(ws.run().1["c"], Failed, "the builder would stop at the same errors");
        ws.ends.clear();
        ws.edit("b", &format!("{B}pub fn added() {{}}\n"));
        let (compiled, outcomes) = ws.run();
        assert_eq!((outcomes["b"], outcomes["c"]), (Built, Built), "{compiled:?}");
        ws.edit("b", B);
        ws.edit("c", C);
        assert_eq!(ws.run().0.len(), 2);
    }
}

/// What uses it keeps an older index, which no save here moves.
#[test]
fn test_a_library_that_no_unit_is_compiled_against_is_left() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = ws(&dir);
    ws.keep("c", "dev-0");
    ws.edit("b", &format!("{B}pub fn added() {{}}\n"));
    let (compiled, outcomes) = ws.run();
    assert_eq!((compiled.len(), outcomes["b"]), (0, Skipped), "{compiled:?}");
    assert_eq!(ws.run().1.len(), 0, "the text is known");
    ws.ends.insert("b", BuiltWithErrors);
    ws.edit("b", B_WITH_ERROR);
    assert_eq!(ws.run().0.len(), 0);
}

/// A run of the builder with nothing to do for a unit gave it a new number, and the libraries above it looked older than
/// it: the next save compiled them again.
#[test]
fn test_what_the_builder_finds_as_it_was_is_no_newer() {
    let dir = tempfile::tempdir().unwrap();
    let ws = ws(&dir);
    let settle = |told: &Told| record(&ws.variant(), &ws.root, SystemTime::now(), true, told);
    let names = |units: &[&str]| units.iter().map(|unit| unit.to_string()).collect();
    settle(&Told { older: names(&["b"]), found: HashSet::new() });
    assert_eq!(ws.saved("c", EDITED), ["c"], "what is known of `b` stays");
    settle(&Told { older: HashSet::new(), found: names(&["b", "c"]) });
    assert_eq!(ws.saved("c", C), ["c libc"]);
    // Compiled here, a library is newer than the one the builder finds by the date of the file.
    assert_eq!(ws.saved("a", "pub fn f() -> u64 {\n    1\n}\n").len(), 3);
    settle(&Told::default());
    assert_eq!(ws.saved("c", EDITED), ["c liba libb libc"]);
}
