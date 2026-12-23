/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::{answer_for, other_version, read_unbuilt, Unbuilt};
use std::fs;
use std::path::Path;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

const RING: &str =
    "pub struct AsyncRingConsumer<T> { x: T }\nimpl<T> AsyncRingConsumer<T> {\n    pub async fn recv_detailed(&mut self) -> u64 { 0 }\n    pub fn builder() -> u8 { 0 }\n}\n";

/// A workspace whose `ringfire` 0.6 and `ipc-api` (git) stand in empty, with `ringfire` 0.2 built for another dependency.
fn workspace(root: &Path, home: &Path) -> Vec<Unbuilt> {
    write(
        &root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"ringfire\"\nversion = \"0.6.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n\
         [[package]]\nname = \"ringfire\"\nversion = \"0.2.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n\
         [[package]]\nname = \"ipc-api\"\nversion = \"0.4.0\"\nsource = \"git+ssh://git@example.com/ipc-api.git?tag=v0.4.0#1a2b3c4d5e6f7a8b\"\n",
    );
    let deps = root.join("target/ridx_cargo/dev/debug/deps");
    for (name, extra) in [("ringfire", "-abc"), ("ipc_api", "-def")] {
        let stand_in = format!("ridx-stand-in-{name}{extra}.rs");
        write(&deps.join(&stand_in), "");
        write(&deps.join(format!("{name}{extra}.d")), &format!("lib{name}.rmeta: {}\n", deps.join(&stand_in).display()));
    }
    write(&root.join("target/ridx/ridx_manifest.json"), r#"{ "dependency_shards": [{ "name": "ringfire", "version": "0.2.0" }] }"#);
    let registry = home.join("registry/src/index.example-1");
    write(&registry.join("ringfire-0.6.0/src/lib.rs"), "pub mod async_ring;\npub fn default() -> u8 { 0 }\n");
    write(&registry.join("ringfire-0.6.0/build.rs"), "fn main() {}\n");
    write(&registry.join("ringfire-0.6.0/tests/regression.rs"), "fn within() {}\n");
    write(&registry.join("ringfire-0.6.0/src/async_ring.rs"), RING);
    write(&registry.join("ringfire-0.2.0/src/async_ring.rs"), RING);
    let checkout = home.join("git/checkouts/ipc-api-5720/1a2b3c4");
    write(&checkout.join("Cargo.toml"), "[package]\nname = \"ipc-api\"\nversion = \"0.4.0\"\n");
    write(&checkout.join("src/lib.rs"), "pub mod private;\npub mod market;\npub use ringfire;\npub mod r#type;\n");
    write(&checkout.join("src/type.rs"), "pub fn gen() {}\npub struct Kind;\nimpl Kind {\n    pub fn r#match(&self) {}\n    pub fn gen() {}\n}\n");
    write(&checkout.join("src/private.rs"), "pub struct Slot { pub asset_id: u32 }\n");
    write(&checkout.join("src/market.rs"), "pub struct MarketEvent { pub asset_id: u32 }\n");
    read_unbuilt(root, home)
}

#[test]
fn test_a_name_from_a_crate_that_does_not_build_here_is_found_in_its_sources() {
    let dir = tempfile::tempdir().unwrap();
    let (root, home) = (dir.path().join("ws"), dir.path().join("cargo"));
    let crates = workspace(&root, &home);
    let mut packages: Vec<&str> = crates.iter().map(|c| c.package.as_str()).collect();
    packages.sort();
    assert_eq!(packages, ["ipc-api", "ringfire"], "ringfire 0.2 is indexed, 0.6 is not");
    let file = "use ipc_api::private::Slot;\n\
                fn f() {\n\
                \x20       slot = orders.recv_detailed() => {\n\
                \x20       let c = AsyncRingConsumer::<Slot>::builder();\n\
                \x20   let slot = 1;\n\
                \x20   let s = \"no recv_detailed in a string\"; // nor recv_detailed in a comment\n\
                \x20   main(); within();\n\
                }\n\
                #[serde(default)]\n\
                fn g() -> u8 { default() }\n";
    let lib = root.join("src/lib.rs");
    let at = |line: usize, name: &str, nth: usize| {
        let text = file.lines().nth(line).unwrap();
        answer_for(&crates, &lib, file, line, text.match_indices(name).nth(nth).unwrap().0 as u32 + 2)
    };
    let target = |v: Option<serde_json::Value>| {
        v.map(|v| (v["uri"].as_str().unwrap_or_default().rsplit("/src/").next().unwrap().to_string(), v["range"]["start"]["line"].as_u64().unwrap()))
    };

    assert_eq!(target(at(2, "recv_detailed", 0)), Some(("async_ring.rs".to_string(), 2)), "the method in the version this code uses");
    assert!(at(2, "recv_detailed", 0).unwrap()["uri"].as_str().unwrap().contains("ringfire-0.6.0"));
    assert_eq!(target(at(3, "builder", 0)), Some(("async_ring.rs".to_string(), 3)), "an item of the type before `::`");
    assert_eq!(target(at(0, "private", 0)), Some(("lib.rs".to_string(), 0)), "an item at the top of the crate");
    assert_eq!(target(at(0, "Slot", 0)), Some(("private.rs".to_string(), 0)), "an item at the top of a module's file");
    assert_eq!(target(at(9, "default", 0)), Some(("lib.rs".to_string(), 1)), "a function of these crates");
    assert!(at(4, "slot", 0).is_none(), "a local is no item of these crates");
    assert!(at(5, "recv_detailed", 0).is_none() && at(5, "recv_detailed", 1).is_none(), "a string, a comment");
    assert!(at(8, "default", 0).is_none(), "an attribute");
    assert!(at(6, "main", 0).is_none() && at(6, "within", 0).is_none(), "a build script, a test of the crate");
    assert!(answer_for(&crates, &lib, "fn f() {\n        slot = orders.recv_detailed() => {\n", 1, 25).is_none(), "a file that names none of these crates");

    // A file of such a crate, gone to from one of its definitions, names its own items without the crate's name.
    let own = home.join("registry/src/index.example-1/ringfire-0.6.0/src/other.rs");
    let text = "fn f(c: &AsyncRingConsumer<u8>) -> u8 { c.x }\n";
    let in_crate = |name: &str| answer_for(&crates, &own, text, 0, text.rfind(name).unwrap() as u32 + 1);
    assert_eq!(target(in_crate("AsyncRingConsumer")), Some(("async_ring.rs".to_string(), 0)), "a type by its bare name");
    assert_eq!(target(in_crate("x")), Some(("async_ring.rs".to_string(), 0)), "a field after `.`, not called");

    // Two types with a field of the name: the one the file names.
    let text = "use ipc_api::market::MarketEvent;\nfn f(event: MarketEvent) -> u32 { event.asset_id }\n";
    let field = answer_for(&crates, &lib, text, 1, text.lines().nth(1).unwrap().find("asset_id").unwrap() as u32 + 2);
    assert_eq!(target(field), Some(("market.rs".to_string(), 0)));
    let text = "use ipc_api::private;\nfn f(event: &u8) -> u32 { event.asset_id }\n";
    let both = answer_for(&crates, &lib, text, 1, text.lines().nth(1).unwrap().find("asset_id").unwrap() as u32 + 2);
    assert_eq!(both.and_then(|v| v.as_array().map(Vec::len)), Some(2), "neither named: both");

    // Names written with `r#`: `r#gen` is called `gen` there, a keyword of every edition has its `r#` in both places.
    let text = "fn f(x: ipc_api::r#type::r#Kind) { ipc_api::r#type::r#gen(); x.r#match(); r#Kind::r#gen(); }\n";
    let named = |name: &str, nth: usize| target(answer_for(&crates, &lib, text, 0, text.match_indices(name).nth(nth).unwrap().0 as u32 + 2));
    let found = |line: u64| Some(("type.rs".to_string(), line));
    assert_eq!([named("r#Kind", 0), named("r#gen", 0), named("r#match", 0), named("r#gen", 1)], [found(1), found(0), found(3), found(4)]);
    assert_eq!(named("r#type", 1), Some(("lib.rs".to_string(), 3)), "the module at the top of the crate");
}

#[test]
fn test_the_type_an_item_is_a_member_of() {
    use super::member_of;
    assert_eq!(member_of("impl<T> AsyncRingConsumer<T>"), "AsyncRingConsumer");
    assert_eq!(member_of("impl<T: Clone> fmt::Display for ring::Ring<T>"), "Ring");
    assert_eq!(member_of("MarketEvent"), "MarketEvent");
    assert_eq!(member_of("impl old::r#type::Go for old::r#type<u8>"), "r#type");
}

#[test]
fn test_an_answer_in_another_version_of_such_a_crate_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let (root, home) = (dir.path().join("ws"), dir.path().join("cargo"));
    let crates = workspace(&root, &home);
    let registry = home.join("registry/src/index.example-1");
    assert!(other_version(&crates, &registry.join("ringfire-0.2.0/src/async_ring.rs")));
    assert!(!other_version(&crates, &registry.join("ringfire-0.6.0/src/async_ring.rs")));
    assert!(other_version(&crates, &home.join("git/checkouts/ipc-api-5720/0f0f0f0/src/private.rs")));
    assert!(!other_version(&crates, &registry.join("tokio-1.48.0/src/lib.rs")));
}
