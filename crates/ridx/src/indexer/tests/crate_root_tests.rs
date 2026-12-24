/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where the name of a crate leads: to the start of its text.

use super::sample::{package, Sample};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::IndexBuilder;
use std::collections::BTreeSet;

/// Test code put in front of all else changes nothing for the crates above, and they are not compiled. Their uses of the
/// crate's name moved with the item that was the first before.
#[test]
fn test_a_crate_stays_at_the_start_of_its_text() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_crate_root");
    let _env = EnvGuard::set("RUSTC_WRAPPER", "");
    let sample = Sample::new(&dir, &driver, IndexBuilder::Cargo, &[]);
    let low = "pub fn low() {}\n";
    let tests = "#[cfg(test)]\nmod tests {}\n";
    assert!(sample.save(&[
        ("Cargo.toml", "[workspace]\nresolver = \"2\"\nmembers = [\"base\", \"app\"]\n"),
        ("base/Cargo.toml", &package("base", "")),
        ("base/src/lib.rs", low),
        ("app/Cargo.toml", &package("app", "[dependencies]\nbase = { path = \"../base\" }\n")),
        ("app/src/lib.rs", "pub fn upper() {\n    base::low();\n}\n"),
    ]));
    let named = || {
        let mut places = BTreeSet::new();
        for shard in fs::read_dir(sample.variant().unwrap()).unwrap().flatten().map(|entry| entry.path()) {
            if shard.extension().is_some_and(|extension| extension == "ridx") {
                let index = ridx_format::IndexReader::open(&shard).unwrap();
                places.extend(index.references().iter().filter(|used| index.get_str(used.target_path_offset()) == "base").map(|used| (used.target_line(), used.target_col())));
            }
        }
        places
    };
    assert_eq!(named(), BTreeSet::from([(1, 1)]));
    for (case, text, at) in [
        ("tests in front", format!("{tests}{low}"), (1, 1)),
        ("a comment in front of them", format!("// Moved.\n{tests}{low}"), (2, 1)),
        ("a body", format!("// Moved.\n{tests}{}", low.replace("{}", "{\n    let _ = 1;\n}")), (2, 1)),
        ("without the tests", format!("// Moved.\n{low}"), (2, 1)),
        ("docs in front", format!("//! Docs.\n{low}"), (1, 1)),
    ] {
        assert!(!sample.save(&[("base/src/lib.rs", &text)]), "{case}: that took the builder");
        assert_eq!(named(), BTreeSet::from([at]), "{case}");
        sample.check(case);
    }
}
