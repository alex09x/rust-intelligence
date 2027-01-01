/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Exercise a metadata-only wrapper invocation, including the fallback to rustc on a cache miss.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

struct Sample(PathBuf);
impl Drop for Sample {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compile(root: &Path, run: &str, krate: &str, enable: bool) -> serde_json::Value {
    let store = root.join("store");
    let pkg = store.join("sources").join(krate);
    let ws = root.join(run);
    let out = store.join(format!("cas-ephemeral-{run}/tmp/{krate}"));
    let suffix = "-0123456789abcdef";
    fs::create_dir_all(&out).unwrap();
    fs::create_dir_all(ws.join(".deps")).unwrap();
    let toolchain = Command::new("rustc").args(["--print", "sysroot"]).output().unwrap();
    assert!(toolchain.status.success());
    let sysroot = Path::new(std::str::from_utf8(&toolchain.stdout).unwrap().trim());
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ridx-driver"));
    // Mitts runs the compiler in the dependency directory. rustc records its cwd in metadata.
    cmd.current_dir(&pkg)
        .arg(sysroot.join("bin").join(format!("rustc{}", env::consts::EXE_SUFFIX)))
        .args(["--crate-name", krate])
        .arg(pkg.join("src/lib.rs"))
        .args(["--edition", "2021", "--crate-type", "rlib", "--emit=dep-info,metadata", "-C", "metadata=0123456789abcdef"])
        .args(["-C", &format!("extra-filename={suffix}"), "--out-dir"])
        .arg(&out)
        .args(["--cap-lints", "allow"])
        .env_remove("CARGO_PRIMARY_PACKAGE")
        .env_remove("OUT_DIR")
        .env("RIDX_DRIVER_BIN", env!("CARGO_BIN_EXE_ridx-driver"))
        .env("CARGO_MANIFEST_DIR", &pkg)
        .env("CARGO_PKG_VERSION", "1.0.0")
        .env("MITTS_CACHE_DIR", &store)
        .env("CARGO_TARGET_DIR", ws.join("target"))
        .env("RIDX_WORKSPACE_ROOT", &ws)
        .env("RIDX_OUT_DIR", &ws)
        .env("RIDX_CACHE_DIR", root.join("index"))
        .env("RIDX_KEEP_DIR", ws.join("keep"))
        .env("RIDX_KEEP_RUN", run)
        .env("RIDX_GIVEN_ENV", "PATH")
        .env("RIDX_MITTS_SYSROOT", sysroot)
        .env("RIDX_MITTS_RESTORE", if enable { "1" } else { "0" });
    if krate == "client" {
        let library = store.join(format!("cas-ephemeral-{run}/tmp/helper/libhelper{suffix}.rmeta"));
        cmd.args(["--extern", &format!("helper={}", library.display())]);
    }
    if run == "other-sysroot" {
        cmd.env("RIDX_MITTS_SYSROOT", root);
    }
    if run == "other-store" {
        cmd.env("MITTS_CACHE_DIR", root);
    }
    if run == "other-flags" {
        cmd.args(["--cfg", "new_feature"]);
    }
    if run == "generated" {
        let generated = ws.join("generated");
        fs::create_dir_all(&generated).unwrap();
        cmd.env("OUT_DIR", generated);
    }
    let result = cmd.output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(out.join(format!("lib{krate}{suffix}.rmeta")).is_file(), "{run}");
    let info = fs::read_to_string(out.join(format!("{krate}{suffix}.d"))).unwrap();
    assert!(info.contains(&format!("cas-ephemeral-{run}")));
    let record = ws.join(format!(".deps/{krate}{suffix}.json"));
    serde_json::from_slice(&fs::read(record).unwrap()).unwrap()
}

#[test]
fn same_store_rebuilds_the_record_with_current_paths() {
    let sample =
        Sample(env::temp_dir().join(format!("reuse-metadata-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())));
    fs::create_dir_all(&sample.0).unwrap();
    let root = sample.0.canonicalize().unwrap();
    for (krate, text) in [("helper", "pub struct Item;"), ("client", "pub fn make() -> helper::Item { helper::Item }")] {
        let dir = root.join("store/sources").join(krate);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.rs"), text).unwrap();
        fs::write(dir.join("Cargo.toml"), format!("[package]\nname=\"{krate}\"\nversion=\"1.0.0\"\n")).unwrap();
    }
    let first = compile(&root, "first", "helper", true);
    let cold = compile(&root, "first", "client", true);
    assert_ne!(cold["restored"], true);
    fs::remove_dir_all(root.join("first")).unwrap();
    fs::remove_dir_all(root.join("store/cas-ephemeral-first")).unwrap();
    let next = compile(&root, "second", "helper", true);
    assert_eq!(next["restored"], true);
    assert_eq!(next["unit_key"], first["unit_key"]);
    // Failing to publish one of the record names must leave rustc in charge of the whole unit.
    let blocked = format!("blocked/.deps/helper_{}.json", first["stable_crate_id"].as_str().unwrap());
    fs::create_dir_all(root.join(blocked)).unwrap();
    assert_ne!(compile(&root, "blocked", "helper", true)["restored"], true);
    let hit = compile(&root, "second", "client", true);
    assert_eq!(hit["restored"], true);
    assert!(!hit["restore_key"].as_str().unwrap().is_empty());
    assert_eq!(hit["extern_units"]["helper"], next["unit_key"]);
    assert_eq!(hit["generation"], cold["generation"]);
    assert_ne!(hit["compiler_args"], cold["compiler_args"]);
    assert!(!hit["compiler_args"].to_string().contains("first"));
    assert_ne!(compile(&root, "disabled", "helper", false)["restored"], true);
    compile(&root, "missing", "helper", true);
    fs::remove_dir_all(root.join("missing/.deps")).unwrap();
    assert_ne!(compile(&root, "missing", "client", true)["restored"], true);
    for run in ["other-sysroot", "other-store", "other-flags", "generated"] {
        assert_ne!(compile(&root, run, "helper", true)["restored"], true, "{run}");
    }
    let object = root.join("index/experimental-mitts-v1").join(next["restore_key"].as_str().unwrap());
    let mut damaged = fs::read(&object).unwrap();
    let needle = b"stable_crate_id\":\"";
    let at = damaged.windows(needle.len()).position(|w| w == needle).unwrap() + needle.len();
    damaged[at] = if damaged[at] == b'0' { b'1' } else { b'0' };
    fs::write(&object, damaged).unwrap();
    assert_ne!(compile(&root, "corrupt", "helper", true)["restored"], true);
    let mut damaged = fs::read(&object).unwrap();
    damaged.pop();
    fs::write(&object, damaged).unwrap();
    assert_ne!(compile(&root, "truncated", "helper", true)["restored"], true);
    fs::write(root.join("store/sources/helper/src/lib.rs"), "pub struct Item; pub struct Extra;").unwrap();
    assert_ne!(compile(&root, "source-edit", "helper", true)["restored"], true);
    fs::write(root.join("store/sources/helper/src/lib.rs"), "pub struct Item;").unwrap();
    fs::write(root.join("store/sources/helper/build.rs"), "fn main() {}").unwrap();
    assert_ne!(compile(&root, "script", "helper", true)["restored"], true);
    let raw = root.join("store/sources/raw");
    fs::create_dir_all(raw.join("src")).unwrap();
    fs::write(raw.join("Cargo.toml"), "[package]\nname=\"raw\"\nversion=\"1.0.0\"\n").unwrap();
    fs::write(raw.join("src/lib.rs"), "pub const DATA: &[u8] = include_bytes!(\"data.bin\");").unwrap();
    fs::write(raw.join("src/data.bin"), b"abc\n").unwrap();
    compile(&root, "original", "raw", true);
    fs::write(raw.join("src/data.bin"), b"abc\r\n").unwrap();
    assert_ne!(compile(&root, "changed-bytes", "raw", true)["restored"], true);
}
