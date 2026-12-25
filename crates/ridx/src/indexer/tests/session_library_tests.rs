/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a session compiles its crates against (issue #136): rustc takes no library that was compiled against another build of a crate than
//! the one beside it. `app` uses `facade` and `mid`, these use `base`, and no buffer is of them.

use super::sample::{with_each_builder, Sample, APP, BASE};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::session::{build_session_index, BUSY};

/// Without incremental compilation, as in CI, the check of the target behind a feature has builds of its own with Mitts: `base` lies beside
/// the index, too.
fn samples(test: impl Fn(&Sample, &dyn Fn(&[(&str, &str)]) -> Vec<String>) + Sync) {
    let _lock = lock_indexer_test();
    ["0", "1"].into_iter().for_each(|incremental| samples_with(incremental, &test));
}

fn samples_with(incremental: &str, test: impl Fn(&Sample, &dyn Fn(&[(&str, &str)]) -> Vec<String>) + Sync) {
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_session_libraries");
    let cas = dir.0.canonicalize().unwrap().join("cas");
    let _env = [EnvGuard::set("RIDX_CACHE_DIR", cas), EnvGuard::set("CARGO_INCREMENTAL", incremental), EnvGuard::set("RUSTC_WRAPPER", "")];
    with_each_builder(|builder| {
        let sample = Sample::behind_features(&dir, &driver, builder);
        assert!(sample.save(&[]));
        // The errors of the texts, as rustc says them.
        let errors = |buffers: &[(&str, &str)]| {
            let buffers: Vec<_> = buffers.iter().map(|(file, text)| (sample.ws.join(file), text.to_string())).collect();
            let session = loop {
                match build_session_index(&sample.ws, &sample.ws.join("target/ridx/sessions/1-1"), &buffers) {
                    // A process that is started for the other builder has the open files of this one, and its lock, until its program runs.
                    Err(why) if why == BUSY => std::thread::sleep(std::time::Duration::from_millis(20)),
                    session => break session.unwrap_or_else(|why| panic!("with {builder}: {why}")),
                }
            };
            let of_errors = session.report.messages.iter().filter(|message| message["level"] == "error").map(|message| message["message"].as_str().unwrap());
            // That of two builds of one crate has no code.
            let mut errors: Vec<String> = of_errors.filter(|message| !message.starts_with("aborting due to")).map(str::to_string).collect();
            errors.sort();
            errors.dedup();
            errors
        };
        test(&sample, &errors);
    });
}

/// `text` with `code` in the function `upper`.
fn upper(code: &str) -> String {
    APP.replacen("pub fn upper() {\n", &format!("pub fn upper() {{\n    {code}\n"), 1)
}

#[test]
fn a_library_that_a_save_left_behind_is_compiled_for_the_session() {
    samples(|sample, errors| {
        // Each save is inside a function, and no crate above is compiled for it.
        for (file, text) in [("base/src/lib.rs", "pub fn low() {\n    let _one = 1;\n}\n"), ("app/src/lib.rs", &upper("let _one = 1;")), ("base/src/lib.rs", BASE)] {
            assert!(!sample.save(&[(file, text)]));
        }
        assert_eq!(errors(&[("app/src/lib.rs", &upper("let _: u8 = \"text\";"))]), ["mismatched types"], "with {}", sample.builder);
        assert_eq!(errors(&[("app/src/lib.rs", &upper("let () = base::low();"))]), [""; 0], "with {}", sample.builder);
        assert_eq!(errors(&[("app/tests/plain.rs", "#[test]\nfn plain() {\n    app::upper();\n    let _: u8 = facade::middle();\n}\n")]), ["mismatched types"]);
    });
}

#[test]
fn a_library_between_two_buffers_is_compiled_for_the_session() {
    samples(|sample, errors| {
        let base = format!("{BASE}pub fn fresh() -> u8 {{\n    1\n}}\n");
        let app = upper("let _: u8 = base::fresh();");
        assert_eq!(errors(&[("base/src/lib.rs", &base), ("app/src/lib.rs", &app)]), [""; 0], "with {}", sample.builder);
        assert_eq!(errors(&[("base/src/lib.rs", &base), ("app/src/lib.rs", &upper("let _: u16 = base::fresh();"))]), ["mismatched types"], "with {}", sample.builder);
        // `mid` does not compile against this one. What `app` says itself is told against the crates as they are saved.
        let other = "pub fn lower() {}\n";
        assert_eq!(errors(&[("base/src/lib.rs", other), ("app/src/lib.rs", &upper("let _: u16 = \"text\";"))]), ["mismatched types"], "with {}", sample.builder);
    });
}
