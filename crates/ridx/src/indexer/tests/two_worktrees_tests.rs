/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Two worktrees of one repository share the indexes of their dependencies (issue #197). Each compiles them in a directory of its own, and the library of a
//! dependency has that in it: as the path of a file which its build script wrote, or as its own when it has macros.

use super::failed_build_tests::{index_opts, write};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::IndexBuilder;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

const APP: &str = "pub fn app() -> u32 {\n    user::both() + script::made()\n}\n";

/// The packages `script`, whose code its build script decides, `macros` and `user`, which uses both. They are unpacked where Cargo keeps those of a registry.
fn write_dependencies(root: &Path) {
    let package = |name: &str, more: &str| format!("[package]\nname = \"{name}\"\nversion = \"1.0.0\"\nedition = \"2021\"\n{more}");
    let used = "\n[dependencies]\nscript = { path = \"../script\" }\nmacros = { path = \"../macros\" }\n";
    // The compiler reads `made.rs`, and a macro `items.txt`. No code reads the log.
    let script = r#"fn main() {
    println!("cargo:rerun-if-env-changed=SCRIPT_KIND");
    let kind = std::env::var("SCRIPT_KIND").unwrap_or_default();
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(out.join("made.rs"), "pub fn made() -> u32 {\n    7\n}\n").unwrap();
    std::fs::write(out.join("items.txt"), if kind == "items" { "pub fn item() -> u64 { 1 }" } else { "pub fn item() -> u32 { 1 }" }).unwrap();
    std::fs::write(out.join("log.txt"), out.display().to_string()).unwrap();
    println!("cargo:rustc-env=SCRIPT_VALUE={}", if kind == "value" { "two" } else { "one" });
}
"#;
    let macros = r#"#[proc_macro]
pub fn one(_: proc_macro::TokenStream) -> proc_macro::TokenStream {
    "1".parse().unwrap()
}

#[proc_macro]
pub fn items(_: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::read_to_string(out.join("items.txt")).unwrap().parse().unwrap()
}
"#;
    let script_lib = "include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\nmacros::items!();\npub const VALUE: &str = env!(\"SCRIPT_VALUE\");\n";
    for (file, text) in [
        ("script/Cargo.toml", package("script", "\n[dependencies]\nmacros = { path = \"../macros\" }\n")),
        ("script/build.rs", script.to_string()),
        ("script/src/lib.rs", script_lib.to_string()),
        ("macros/Cargo.toml", package("macros", "\n[lib]\nproc-macro = true\n")),
        ("macros/src/lib.rs", macros.to_string()),
        ("user/Cargo.toml", package("user", used)),
        ("user/src/lib.rs", "pub fn both() -> u32 {\n    script::made() + macros::one!()\n}\n".to_string()),
    ] {
        write(&root.join(".cargo/registry/src/index.example-0"), file, &text);
    }
}

fn write_worktree(dir: &Path) {
    let path = |name: &str| format!("{name} = {{ path = \"../.cargo/registry/src/index.example-0/{name}\" }}\n");
    let manifest = format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{}{}\n[workspace]\n", path("script"), path("user"));
    write(dir, "Cargo.toml", &manifest);
    write(dir, "src/lib.rs", APP);
}

fn dependencies_are_shared(builder: IndexBuilder) {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary().filter(|_| is_installed(builder)) else { return };
    let dir = new_test_dir("ridx_two_worktrees");
    let root = dir.0.canonicalize().unwrap();
    let cas = root.join("cas");
    let _cas = EnvGuard::set("RIDX_CACHE_DIR", &cas);
    write_dependencies(&root);
    let index = |name: &str| {
        let ws = root.join(name);
        write_worktree(&ws);
        let mut options = index_opts(&ws, &cas, &driver);
        options.builder = Some(builder);
        let variant = try_run_indexing(options).expect("index").variant_out_dir;
        let manifest: Value = serde_json::from_slice(&fs::read(ws.join("target/ridx/ridx_manifest.json")).unwrap()).unwrap();
        let of_dependency = |shard: &Value| (shard["name"].as_str().unwrap().to_string(), shard["unit_key"].as_str().unwrap().to_string());
        let keys: BTreeMap<String, String> = manifest["dependency_shards"].as_array().unwrap().iter().map(of_dependency).collect();
        (variant, keys)
    };
    let (_, first) = index("one");
    let (variant, second) = index("two");
    assert_eq!(first.keys().collect::<Vec<_>>(), ["macros", "script", "user"]);
    assert_eq!(first, second);

    // Another text for the macro, or another value of a variable, makes other code.
    for kind in ["items", "value"] {
        let _kind = EnvGuard::set("SCRIPT_KIND", kind);
        let (_, other) = index(kind);
        assert_eq!(other["macros"], first["macros"], "{kind}");
        assert!(["script", "user"].iter().all(|name| other[*name] != first[*name]), "{kind}: {other:?} {first:?}");
    }

    // What the build script wrote for the first is gone with it.
    fs::remove_dir_all(root.join("one")).unwrap();
    let index = ridx_format::WorkspaceIndex::open(&variant).expect("open");
    let user = root.join(".cargo/registry/src/index.example-0/user/src/lib.rs");
    for (file, column) in [(root.join("two/src/lib.rs"), 28), (user, 14)] {
        let found = index.find_definition_at(file.to_str().unwrap(), 2, column).expect("a definition");
        let text = fs::read_to_string(found.resolved_path()).unwrap_or_default();
        assert_eq!((found.name, text.lines().nth(found.start_line as usize - 1)), ("made", Some("pub fn made() -> u32 {")), "{}: {}", file.display(), found.file);
    }
}

#[test]
fn a_second_worktree_takes_the_indexes_of_all_dependencies_with_cargo() {
    dependencies_are_shared(IndexBuilder::Cargo);
}

#[test]
fn a_second_worktree_takes_the_indexes_of_all_dependencies_with_mitts() {
    dependencies_are_shared(IndexBuilder::Mitts);
}
