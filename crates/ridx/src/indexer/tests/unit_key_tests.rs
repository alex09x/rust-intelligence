/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What uses a crate names the unit of it that the index has, whichever of the two was compiled last.

use super::sample::{package, with_each_builder, Sample};
use super::*;
use crate::indexer::driver::find_driver_binary;

/// The crate above an edit of a body is not compiled then. With an edit of its own body it was, against the library as it is
/// now, and got another key in the index: what uses it named a unit that was nowhere. A definition led to a file that does not
/// exist, a rename was refused, and the types from that crate were not known.
#[test]
fn test_bodies_edited_in_two_crates_leave_the_links_to_them() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_unit_keys");
    let _env = [EnvGuard::set("MITTS_CACHE_DIR", dir.0.join("mitts")), EnvGuard::set("RUSTC_WRAPPER", "")];
    with_each_builder(|builder| {
        let sample = Sample::new(&dir, &driver, builder, &[]);
        let base = "pub struct Low;\nimpl Low {\n    pub fn sink(&self) {}\n}\n";
        let mid = "pub struct Thing;\nimpl Thing {\n    pub fn deep(&self) -> base::Low {\n        base::Low\n    }\n}\n";
        let uses = |name: &str| format!("{name} = {{ path = \"../{name}\" }}\n");
        assert!(sample.save(&[
            ("Cargo.toml", "[workspace]\nresolver = \"2\"\nmembers = [\"base\", \"mid\", \"app\"]\n"),
            ("base/Cargo.toml", &package("base", "")),
            ("base/src/lib.rs", base),
            ("mid/Cargo.toml", &package("mid", &format!("[dependencies]\n{}", uses("base")))),
            ("mid/src/lib.rs", mid),
            ("app/Cargo.toml", &package("app", &format!("[dependencies]\n{}{}", uses("base"), uses("mid")))),
            ("app/src/lib.rs", "use mid::Thing;\npub fn upper(thing: &Thing) {\n    let low: base::Low = thing.deep();\n    low.sink();\n}\n"),
        ]));
        sample.check("new");
        let edits = [
            ("a body", "base/src/lib.rs", base.replace("{}", "{\n        let _ = 1;\n    }")),
            ("a body of the crate above", "mid/src/lib.rs", mid.replace("        base::Low\n", "        let low = base::Low;\n        low\n")),
            ("the first body again", "base/src/lib.rs", base.to_string()),
            ("the second one", "mid/src/lib.rs", mid.to_string()),
        ];
        for (case, file, text) in edits {
            assert!(!sample.save(&[(file, &text)]), "with {builder}, {case}: that took the builder");
            sample.check(case);
            sample.check_links(case);
        }
    });
}
