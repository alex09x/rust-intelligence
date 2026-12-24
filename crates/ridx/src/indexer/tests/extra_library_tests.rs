/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Saves in a workspace with targets behind features. The libraries as only these targets have them are not in the index,
//! and each save that changed what such a library offers ran the builder (issue #119).

use super::sample::{package, user, with_each_builder, Edit, Sample, APP, BASE, MID, MORE, PLAIN, UNCLOSED};
use super::*;
use crate::indexer::driver::find_driver_binary;

#[test]
fn test_saves_of_what_targets_behind_features_use() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_extra_libraries");
    let _env = [EnvGuard::set("MITTS_CACHE_DIR", dir.0.join("mitts")), EnvGuard::set("RUSTC_WRAPPER", "")];
    with_each_builder(|builder| {
        let sample = Sample::behind_features(&dir, &driver, builder);
        assert!(sample.save(&[]));
        sample.check("new");
        sample.check_links("new");

        // Each edit, and whether the workspace compiles after it. None runs the builder.
        let base = format!("{BASE}pub fn lower() {{}}\n");
        let body = base.replace("low() {}", "low() {\n    lower();\n}");
        let mid = MID.replace("low();", "low();\n    base::lower();");
        let more = format!("{MORE}pub fn furthest() {{\n    base::lower();\n}}\n");
        let broken = more.replace("base::lower();", "missing();");
        let unread = format!("{more}{UNCLOSED}");
        let last = format!("{body}pub fn lowest() {{}}\n");
        let furthest = user("low").replace("further()", "furthest()");
        let app = format!("{APP}pub fn uppermost() {{\n    upper();\n}}\n");
        let edits: [(&str, bool, Edit); 17] = [
            ("a function more", true, &[("base/src/lib.rs", &base), ("app/tests/app.rs", &user("lower"))]),
            ("a body", true, &[("base/src/lib.rs", &body)]),
            ("the body of the crate above", true, &[("mid/src/lib.rs", &mid)]),
            ("a file only the library with the feature has", true, &[("mid/src/more.rs", &more), ("app/examples/show.rs", &furthest)]),
            ("an error in it", false, &[("mid/src/more.rs", &broken)]),
            ("a save elsewhere", false, &[("app/tests/plain.rs", &format!("// Moved.\n{PLAIN}"))]),
            ("the error mended", true, &[("mid/src/more.rs", &more)]),
            ("a bracket is open in it", false, &[("mid/src/more.rs", &unread)]),
            ("a save below", false, &[("base/src/lib.rs", &last)]),
            ("the bracket is closed", true, &[("mid/src/more.rs", &more), ("app/src/ui.rs", &user("lowest"))]),
            ("an error in a target behind the feature", false, &[("app/benches/speed.rs", &user("missing"))]),
            ("a save of what it uses", false, &[("app/src/lib.rs", &app)]),
            ("that error mended", true, &[("app/benches/speed.rs", &user("lowest").replace("upper", "uppermost"))]),
            ("an error below", false, &[("base/src/lib.rs", &format!("{last}pub fn wrong() {{\n    missing();\n}}\n"))]),
            ("a save above it", false, &[("app/examples/show.rs", &user("lowest"))]),
            ("nothing is wrong any more", true, &[("base/src/lib.rs", &last)]),
            ("a file is moved in the library with the feature", true, &[("mid/src/more.rs", &format!("// Moved.\n{more}"))]),
        ];
        for (case, compiles, edit) in edits {
            assert!(!sample.save(edit), "with {builder}, {case}: that took the builder");
            if compiles {
                sample.check(case);
                sample.check_links(case);
            }
        }
        // The builder finds nothing else.
        assert!(sample.save(&[("app/tests/new.rs", PLAIN)]));
        sample.check("a new test");
        fs::remove_file(sample.ws.join("app/tests/new.rs")).unwrap();
        assert!(sample.save(&[]));
        sample.check("a test removed");
    });
}

/// The library of a program that asks for a feature of another package has the features the index has it with. It was there
/// twice, until the builder ran again.
#[test]
fn test_a_program_that_asks_for_a_feature_of_another_package() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_foreign_feature");
    let _env = [EnvGuard::set("MITTS_CACHE_DIR", dir.0.join("mitts")), EnvGuard::set("RUSTC_WRAPPER", "")];
    with_each_builder(|builder| {
        let sample = Sample::new(&dir, &driver, builder, &["base/src/more.rs"]);
        let program = "[[bin]]\nname = \"ui\"\npath = \"src/ui.rs\"\nrequired-features = [\"base/more\"]\n";
        let base = format!("#[cfg(feature = \"more\")]\npub mod more;\n{BASE}");
        let ui = "fn main() {\n    tool::upper();\n    base::more::further();\n    base::low();\n}\n";
        assert!(sample.save(&[
            ("Cargo.toml", "[workspace]\nresolver = \"2\"\nmembers = [\"base\", \"tool\"]\n"),
            ("base/Cargo.toml", &package("base", "[features]\nmore = []\n")),
            ("base/src/lib.rs", &base),
            ("base/src/more.rs", "pub fn further() {}\n"),
            ("tool/Cargo.toml", &package("tool", &format!("[dependencies]\nbase = {{ path = \"../base\" }}\n{program}"))),
            ("tool/src/lib.rs", "pub fn upper() {\n    base::low();\n}\n"),
            ("tool/src/ui.rs", ui),
        ]));
        let check = |case: &str| {
            sample.check(case);
            sample.check_links(case);
            assert_eq!(sample.beside(), ["base [more]", "tool []"], "with {builder}, {case}");
        };
        check("new");
        assert!(!sample.save(&[("base/src/lib.rs", &format!("{base}pub fn lower() {{}}\n")), ("tool/src/ui.rs", &ui.replace("low()", "lower()"))]));
        check("a save");
        assert!(sample.save(&[("tool/tests/it.rs", "#[test]\nfn it() {\n    tool::upper();\n}\n")]));
        check("a new test");
    });
}
