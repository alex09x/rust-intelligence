/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `--low-memory`: one compiler at a time in a Cargo run, in a direct one and between runs, with the same export as
//! without it. In a test binary of its own, as the mode is of the whole process.
#![cfg(unix)]

use ridx::indexer::{find_driver_binary, low_memory, try_run_indexing, IndexBuilder, IndexOptions};
use ridx::lsp::presentation::flycheck::FlycheckState;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

const CRATES: [&str; 4] = ["a", "b", "c", "d"];

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Four crates that do not depend on each other, so nothing but the job count keeps their compiles apart.
fn write_sources(root: &Path, value: u32) {
    for name in CRATES {
        fs::create_dir_all(root.join(name).join("src")).unwrap();
        fs::write(root.join(name).join("Cargo.toml"), format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")).unwrap();
        fs::write(root.join(name).join("src/lib.rs"), format!("pub fn f_{value}() -> u32 {{ {value} }}\npub fn g() -> u32 {{ f_{value}() }}\n")).unwrap();
    }
    fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"a\", \"b\", \"c\", \"d\"]\nresolver = \"2\"\n").unwrap();
}

/// The most compilers that ran at once since the last call: each adds `+` when it starts and `-` when it ends.
fn most_at_once(log: &Path) -> i32 {
    let text = fs::read_to_string(log).unwrap_or_default();
    let _ = fs::remove_file(log);
    let (mut now, mut most) = (0, 0);
    for line in text.lines() {
        now += if line == "+" { 1 } else { -1 };
        most = most.max(now);
    }
    assert_eq!(now, 0, "a compiler outlived the run");
    most
}

#[test]
fn test_one_compiler_at_a_time_and_the_same_export() {
    let Some(driver) = find_driver_binary() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (root, log, cache) = (dir.join("ws"), dir.join("log"), dir.join("cache"));
    // The only test of this binary, so no other thread reads the environment.
    unsafe { std::env::set_var("RIDX_CACHE_DIR", &cache) };
    let sysroot = Command::new("rustc").args(["--print", "sysroot"]).output().unwrap().stdout;
    let lib = format!("{}/lib", String::from_utf8(sysroot).unwrap().trim());
    let logged = dir.join("driver");
    // A system shell on macOS drops the library path it is started with.
    let body = format!(
        "export DYLD_LIBRARY_PATH='{lib}' LD_LIBRARY_PATH='{lib}'\necho + >> '{0}'\nsleep 0.1\n'{1}' \"$@\"\ncode=$?\necho - >> '{0}'\nexit $code\n",
        log.display(),
        driver.display()
    );
    script(&logged, &body);
    let index = |root: &Path| {
        let options = IndexOptions { path: root.into(), driver_bin: Some(logged.clone()), builder: Some(IndexBuilder::Cargo), ..Default::default() };
        try_run_indexing(options).expect("index")
    };
    let export = |to: &str| {
        let ws = ridx_format::WorkspaceIndex::open(&index(&root).variant_out_dir).expect("open");
        let file = dir.join(to);
        assert_eq!(ridx::scip_export::export(&ws, &root, &file).expect("export").documents, 4);
        fs::read(file).unwrap()
    };
    // From scratch through Cargo, then after an edit of every crate through the direct path.
    let both = || {
        let _ = (fs::remove_dir_all(root.join("target")), fs::remove_dir_all(&cache));
        write_sources(&root, 1);
        let cold = (export("cold.scip"), most_at_once(&log));
        write_sources(&root, 2);
        (cold, (export("edited.scip"), most_at_once(&log)))
    };

    let ((cold, cold_most), (edited, edited_most)) = both();
    assert!(cold_most > 1 && edited_most > 1, "without the mode crates compile side by side: {cold_most}, {edited_most}");
    low_memory::turn_on();
    let ((low_cold, low_cold_most), (low_edited, low_edited_most)) = both();
    assert_eq!((low_cold_most, low_edited_most), (1, 1));
    assert!(cold == low_cold && edited == low_edited, "the mode changes the export");
    assert_ne!(cold, edited);

    // Another workspace's index and the diagnostics of an editor at once.
    let other = dir.join("other");
    write_sources(&other, 3);
    let args = dir.join("args");
    // For the diagnostics only. The index is made by the real one.
    let own = "case \"$*\" in *'--message-format=json --workspace'*) ;; *) exec cargo \"$@\" ;; esac\n";
    script(&dir.join("cargo"), &format!("{own}echo + >> '{0}'\necho \"$@\" > '{1}'\nsleep 0.5\necho - >> '{0}'\n", log.display(), args.display()));
    unsafe { std::env::set_var("RIDX_CARGO", dir.join("cargo")) };
    std::thread::scope(|s| {
        s.spawn(|| index(&other));
        s.spawn(|| FlycheckState::new().run_check(&root, &mut Vec::new()).unwrap());
    });
    assert_eq!(most_at_once(&log), 1);
    assert!(fs::read_to_string(args).unwrap().contains("--jobs 1"), "the diagnostics' Cargo gets one job");
}
