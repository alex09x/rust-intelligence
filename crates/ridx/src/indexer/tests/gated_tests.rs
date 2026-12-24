/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Runs of the builder while a text has an error, in a workspace with targets behind features. A save that mends the text, and
//! uses something new with it, has to reach each unit that the run could not compile.

use super::sample::{package, user, with_each_builder, Sample, APP, BASE, MID, MORE, PLAIN, UNCLOSED};
use super::*;
use crate::indexer::driver::find_driver_binary;

/// The builder compiled the program against a library whose code behind the feature had an error, and the edit that mended it
/// was no change of a unit the index had: the new use was not among the references.
#[test]
fn test_code_behind_a_feature_is_mended_after_a_run_of_the_builder() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_gated");
    let _env = [EnvGuard::set("MITTS_CACHE_DIR", dir.0.join("mitts")), EnvGuard::set("RUSTC_WRAPPER", "")];
    with_each_builder(|builder| {
        let sample = Sample::behind_features(&dir, &driver, builder);
        let broken = MORE.replace("base::low();", "missing();");
        let lower = format!("{BASE}pub fn lower() {{}}\n");
        assert!(sample.save(&[("mid/src/more.rs", &broken)]));
        sample.save(&[("mid/src/more.rs", MORE), ("base/src/lib.rs", &lower), ("app/src/ui.rs", &user("lower"))]);
        sample.check("mended");

        // Now the targets have an index of before. Neither a type error nor an open bracket is in what the check compiles.
        for (case, error) in [("types", &broken), ("bracket", &format!("{MORE}{UNCLOSED}"))] {
            let added = format!("app/tests/{case}.rs");
            assert!(sample.save(&[("mid/src/more.rs", error), (&added, PLAIN)]), "with {builder}, {case}");
            sample.save(&[("app/src/lib.rs", &format!("{APP}pub fn {case}() {{\n    base::lower();\n}}\n"))]);
            let ui = user("lower").replace("upper();", &format!("upper();\n    app::{case}();"));
            sample.save(&[("mid/src/more.rs", MORE), ("app/src/ui.rs", &ui)]);
            sample.check(&format!("{case} mended"));
        }

        // A file that only the library with the feature has is edited with something that is for the builder.
        let more = format!("{MORE}pub fn furthest() {{\n    base::lower();\n}}\n");
        assert!(sample.save(&[("mid/src/more.rs", &more), ("app/tests/last.rs", PLAIN)]));
        assert!(!sample.save(&[("app/examples/show.rs", &user("lower").replace("further()", "furthest()"))]));
        sample.check("a use of what was added then");
    });
}

/// Cargo gives the crate another name after an edit of a manifest. Its text could not be read then, and the record that came
/// back had the arguments of before.
#[test]
fn test_a_manifest_is_edited_while_a_text_cannot_be_read() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_unread_manifest");
    let _env = [EnvGuard::set("MITTS_CACHE_DIR", dir.0.join("mitts")), EnvGuard::set("RUSTC_WRAPPER", "")];
    with_each_builder(|builder| {
        let sample = Sample::behind_features(&dir, &driver, builder);
        sample.save(&[]);
        let workspace = "[workspace]\nresolver = \"2\"\nmembers = [\"dep\", \"base\", \"mid\", \"facade\", \"app\"]\n";
        let (base, dep) = (package("base", "[dependencies]\ndep = { path = \"../dep\" }\n"), package("dep", ""));
        let deep = BASE.replace("{}", "{\n    dep::deepest();\n}");
        let unread = [("mid/src/lib.rs", format!("{MID}{UNCLOSED}")), ("app/src/ui.rs", format!("{}{UNCLOSED}", user("low")))];
        let edits = unread.iter().map(|(file, text)| (*file, text.as_str()));
        let edits: Vec<(&str, &str)> =
            edits.chain([("Cargo.toml", workspace), ("dep/Cargo.toml", &dep), ("dep/src/lib.rs", "pub fn deepest() {}\n"), ("base/Cargo.toml", &base)]).collect();
        assert!(sample.save(&edits));
        // The dependency is used only now.
        sample.save(&[("base/src/lib.rs", &deep)]);
        sample.save(&[("mid/src/lib.rs", MID)]);
        sample.save(&[("app/src/ui.rs", &user("low").replace("base::low();", "base::low();\n    app::upper();"))]);
        sample.check("mended");
        assert!(!sample.save(&[("base/src/lib.rs", &format!("{deep}pub fn lower() {{}}\n")), ("app/tests/app.rs", &user("lower"))]));
        sample.check("a save after it");
    });
}
