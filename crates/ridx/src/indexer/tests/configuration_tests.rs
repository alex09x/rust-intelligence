/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Edits of what the crates are compiled with: a manifest, a profile, the state of another branch. Cargo has another name
//! for each unit above such an edit then, and the index had the crate under both names.

use super::sample::{package, user, with_each_builder, Sample, APP, BASE, MID, PLAIN};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::{try_run_indexing, IndexBuilder};
use std::collections::BTreeMap;
use std::time::SystemTime;

/// The libraries the builder made, each with its time.
fn libraries(sample: &Sample) -> BTreeMap<PathBuf, SystemTime> {
    let (mut found, mut dirs) = (BTreeMap::new(), vec![sample.ws.join("target/ridx_cargo")]);
    while let Some(dir) = dirs.pop() {
        for path in fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()) {
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rmeta") {
                let time = fs::metadata(&path).unwrap().modified().unwrap();
                found.insert(path, time);
            }
        }
    }
    found
}

#[test]
fn test_edits_of_manifests_leave_each_crate_once_in_the_index() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_configurations");
    let _env = [EnvGuard::set("MITTS_CACHE_DIR", dir.0.join("mitts")), EnvGuard::set("RUSTC_WRAPPER", "")];
    with_each_builder(|builder| {
        let sample = Sample::behind_features(&dir, &driver, builder);
        let (saved, built) = (
            |case: &str, edits: &[(&str, &str)]| assert!(!sample.save(edits), "with {builder}, {case}: that took the builder"),
            |edits: &[(&str, &str)]| assert!(sample.save(edits)),
        );
        built(&[]);
        sample.check("new");

        let workspace = "[workspace]\nresolver = \"2\"\nmembers = [\"dep\", \"base\", \"mid\", \"facade\", \"app\"]\n";
        let deep = BASE.replace("{}", "{\n    dep::deepest();\n}");
        let base = package("base", "[dependencies]\ndep = { path = \"../dep\" }\n");
        built(&[
            ("Cargo.toml", workspace),
            ("dep/Cargo.toml", &package("dep", "")),
            ("dep/src/lib.rs", "pub fn deepest() {}\n"),
            ("base/Cargo.toml", &base),
            ("base/src/lib.rs", &deep),
        ]);
        sample.check("a dependency more");
        let lower = format!("{deep}pub fn lower() {{}}\n");
        saved("a save after it", &[("base/src/lib.rs", &lower), ("app/tests/app.rs", &user("lower"))]);
        sample.check("a save after it");

        let optimized = format!("{workspace}[profile.dev]\nopt-level = 1\n");
        built(&[("Cargo.toml", &optimized)]);
        sample.check("another profile");
        let first = sample.variant().unwrap();
        // The library of before was compiled against `lower` with this body, and the program against the one after it.
        saved("a body", &[("base/src/lib.rs", &lower.replace("lower() {}", "lower() {\n    low();\n}"))]);
        saved("the body above it", &[("mid/src/lib.rs", &MID.replace("low();", "low();\n    base::lower();"))]);
        sample.check("the body above it");

        built(&[("Cargo.toml", workspace), ("base/src/lib.rs", &lower)]);
        sample.check("back to the profile of before");
        saved("a save after that", &[("app/src/lib.rs", &format!("{APP}pub fn uppermost() {{\n    base::lower();\n}}\n"))]);
        sample.check("a save after that");

        fs::remove_dir_all(&first).unwrap();
        built(&[("Cargo.toml", &optimized)]);
        assert_eq!(sample.variant().unwrap(), first);
        sample.check("back to an index that is gone");
    });
}

/// With all features no target is left out, and nothing told which packages are of the workspace: the index kept the crates of
/// the last configuration beside the ones that Cargo had compiled before.
#[test]
fn test_an_index_with_all_features_that_is_gone_is_made_again() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_all_features");
    let _env = EnvGuard::set("RUSTC_WRAPPER", "");
    let mut sample = Sample::behind_features(&dir, &driver, IndexBuilder::Cargo);
    (sample.all_features, sample.hidden) = (true, &[]);
    sample.save(&[]);
    sample.check("new");
    let first = sample.variant().unwrap();
    let workspace = fs::read_to_string(sample.ws.join("Cargo.toml")).unwrap();
    sample.save(&[("Cargo.toml", &format!("{workspace}[profile.dev]\nopt-level = 1\n"))]);
    sample.check("another profile");
    fs::remove_dir_all(&first).unwrap();
    sample.save(&[("Cargo.toml", &workspace)]);
    assert_eq!(sample.variant().unwrap(), first);
    sample.check("back to an index that is gone");
}

/// Every dependency was compiled again after a manifest was saved with a typo in it.
#[test]
fn test_a_typo_in_a_manifest_costs_nothing() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_typo");
    let _env = EnvGuard::set("RUSTC_WRAPPER", "");
    let sample = Sample::behind_features(&dir, &driver, IndexBuilder::Cargo);
    sample.save(&[]);
    let before = libraries(&sample);
    let workspace = fs::read_to_string(sample.ws.join("Cargo.toml")).unwrap();
    let variants = || fs::read_dir(sample.ws.join("target/ridx/variants")).unwrap().count();
    let known = variants();
    fs::write(sample.ws.join("Cargo.toml"), format!("{workspace}[profile.dev]\nopt-level = \n")).unwrap();
    assert!(try_run_indexing(sample.options()).is_err());
    assert_eq!((sample.uses_of("low").len(), variants()), (5, known), "the index of before stands");
    sample.save(&[("Cargo.toml", &workspace)]);
    sample.check("mended");
    assert!(before.len() > 4 && libraries(&sample) == before, "nothing is compiled again");
}

/// A test with the name of its package was taken for the unit tests of the library, and left the index with them.
#[test]
fn test_a_test_named_like_its_package_keeps_its_index() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_same_name");
    let _env = [EnvGuard::set("MITTS_CACHE_DIR", dir.0.join("mitts")), EnvGuard::set("RUSTC_WRAPPER", "")];
    with_each_builder(|builder| {
        let sample = Sample::behind_features(&dir, &driver, builder);
        sample.save(&[]);
        let uses = ["app/benches/speed.rs:5", "app/examples/show.rs:5", "app/src/ui.rs:5", "app/tests/app.rs:5", "mid/src/lib.rs:4"];
        assert_eq!(sample.uses_of("low"), uses);
        assert!(sample.save(&[("app/src/lib.rs", &format!("{APP}pub fn wrong() {{\n    missing();\n}}\n")), ("app/tests/new.rs", PLAIN)]));
        assert_eq!(sample.uses_of("low"), uses, "{builder}: what cannot be compiled is as it was");
        sample.save(&[("app/src/lib.rs", APP)]);
        sample.check("mended");
    });
}
