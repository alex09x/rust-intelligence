/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A unit compiled again without Cargo has the variables Cargo set for it. Cargo 1.100 keeps what a build script printed
//! in another file, and the variables of the script were not found: every save of a crate reading one with `env!`
//! "had errors", and the crates behind it kept their last index.

use super::failed_build_tests::{index_opts, shard_defs, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::session::build_session_index;
use std::path::Path;

/// The files under `dir` holding `text`.
fn files_with(dir: &Path, text: &str, found: &mut Vec<PathBuf>) {
    for path in fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
        if path.is_dir() {
            files_with(&path, text, found);
        } else if fs::read(&path).is_ok_and(|bytes| bytes.windows(text.len()).any(|w| w == text.as_bytes())) {
            found.push(path);
        }
    }
}

#[test]
fn test_a_unit_keeps_the_variables_cargo_set_and_no_other() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let _tokens = (EnvGuard::set("CARGO_REGISTRY_TOKEN", "a-registry-token"), EnvGuard::set("CARGO_REGISTRIES_MINE_TOKEN", "a-registry-token"));
    let dir = new_test_dir("ridx_unit_env");
    let root = dir.0.canonicalize().unwrap();
    let (ws, cas) = (root.join("ws"), root.join("cas"));
    write(&ws, "Cargo.toml", "[workspace]\nmembers = [\"app\", \"util\"]\nresolver = \"2\"\n");
    write(&ws, ".cargo/config.toml", "[env]\nUTIL_LEVEL = \"debug\"\n\n[env.UTIL_HOME]\nvalue = \"home\"\nrelative = true\n");
    write(&ws, "util/Cargo.toml", "[package]\nname = \"util\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&ws, "util/build.rs", "fn main() {\n    println!(\"cargo::rustc-env=UTIL_BUILT_BY=script\");\n    println!(\"cargo:rustc-env=RIDX_BUILD_OF_UTIL=script\");\n}\n");
    let util = "pub const READ: [&str; 5] = [env!(\"UTIL_BUILT_BY\"), env!(\"RIDX_BUILD_OF_UTIL\"), env!(\"UTIL_LEVEL\"), env!(\"UTIL_HOME\"), env!(\"CARGO\")];\n";
    write(&ws, "util/src/lib.rs", util);
    write(&ws, "app/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nutil = { path = \"../util\" }\n");
    write(&ws, "app/src/lib.rs", "pub fn app() -> &'static str {\n    util::READ[0]\n}\n");
    try_run_indexing(index_opts(&ws, &cas, &driver)).expect("index");

    {
        let _cas = EnvGuard::set("RIDX_CACHE_DIR", &cas);
        let buffer = (ws.join("util/src/lib.rs"), format!("{util}pub fn typed() {{}}\n"));
        let session = build_session_index(&ws, &ws.join("target/ridx/sessions/1-1"), &[buffer]).expect("session");
        assert!(session.report.messages.is_empty(), "a diagnostic pull: {:?}", session.report.messages);
    }

    // The first save goes on from what Cargo's run recorded, the second from what the first did.
    for name in ["first", "second"] {
        write(&ws, "util/src/lib.rs", &format!("{util}pub fn {name}_added() -> u32 {{\n    1\n}}\n"));
        write(&ws, "app/src/lib.rs", &format!("pub fn {name}_use() -> u32 {{\n    util::{name}_added()\n}}\n"));
        let variant = try_run_indexing(index_opts(&ws, &cas, &driver)).expect("reindex").variant_out_dir;
        assert!(ws.join("target/ridx-direct/deps").is_dir(), "compiled without Cargo");
        let app = shard_defs(&variant, "app").unwrap_or_default();
        assert!(app.contains(&format!("{name}_use")), "after the {name} save `util` had errors, and `app` kept its last index: {app:?}");
    }

    let mut found = Vec::new();
    files_with(&ws.join("target/ridx"), "a-registry-token", &mut found);
    assert!(found.is_empty(), "the user's registry token is recorded in {found:?}");
}
