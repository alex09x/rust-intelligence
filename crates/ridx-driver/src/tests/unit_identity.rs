/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A crate of the workspace keeps its key when it is compiled again.

use super::*;

/// With the files of its libraries in the key, an edit of a body in `low` and one in `mid` left each crate that uses `mid`
/// with the name of a unit that was in no index.
#[test]
fn test_a_crate_keeps_its_key_when_its_library_changes() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let temp_dir = std::env::temp_dir().join(format!("ridx_driver_unit_identity_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    let (ws, out, libs) = (temp_dir.join("ws"), temp_dir.join("out"), temp_dir.join("libs"));
    for dir in [&ws.join("low"), &ws.join("mid"), &libs, &out.join(ridx_format::STALE_DIR).join(".deps")] {
        fs::create_dir_all(dir).unwrap();
    }
    let sysroot = std::process::Command::new("rustc").args(["--print", "sysroot"]).output().unwrap();
    let sysroot = String::from_utf8_lossy(&sysroot.stdout).trim().to_string();
    let library = format!("low={}", libs.join("liblow-1.rmeta").display());
    let compile = |name: &str, unit: &str, text: &str, options: &[&str]| {
        let package = ws.join(name);
        let source = package.join("lib.rs");
        fs::write(&source, text).unwrap();
        let (source, libs) = (source.display().to_string(), libs.display().to_string());
        let (file, id) = (format!("extra-filename=-{unit}"), format!("metadata={unit}"));
        let args = ["rustc", &source, "--crate-name", name, "--crate-type", "lib", "--emit=metadata", "--out-dir", &libs, "-C", &file, "-C", &id, "--sysroot", &sysroot];
        let env = DriverEnv { manifest_dir: Some(package), ..DriverEnv::for_test(&out) };
        assert!(run_driver_with_env(args.iter().chain(options).map(|arg| arg.to_string()).collect(), env).is_ok());
    };
    let (shard, record) = (out.join("mid-2.ridx"), out.join(".deps/mid-2.json"));
    let read = || serde_json::from_slice::<serde_json::Value>(&fs::read(&record).unwrap()).unwrap();
    // Compiles `mid` against `low` with this body, and says whether its index was made again. The one there is marked.
    let mid = |body: &str, options: &[&str]| {
        compile("low", "1", &format!("#[inline]\npub fn low() -> u8 {{\n    {body}\n}}\n"), &[]);
        let index = fs::read(&shard).ok();
        index.iter().for_each(|index| fs::write(&shard, [&index[..], b"\0"].concat()).unwrap());
        let options = [&["--extern", library.as_str()], options].concat();
        compile("mid", "2", "pub fn mid() -> u8 {\n    low::low()\n}\n", &options);
        let is_new = index.map(|index| index.len() + 1) != Some(fs::read(&shard).unwrap().len());
        assert_eq!(ridx_format::IndexReader::open(&shard).unwrap().unit_key(), read()["unit_key"]);
        is_new
    };

    assert!(mid("1", &[]));
    let first = read();
    assert!(!mid("1", &[]), "nothing changed");
    assert!(mid("2", &[]), "`low` is compiled into it");
    let second = read();
    assert_eq!((&first["unit_key"], &first["generation"]), (&second["unit_key"], &second["generation"]));
    assert_ne!(first["inputs"], second["inputs"]);

    // A run of the builder has the record set aside.
    fs::rename(&record, out.join(ridx_format::STALE_DIR).join(".deps/mid-2.json")).unwrap();
    assert!(!mid("2", &[]), "nothing changed");
    assert_eq!(read(), second);
    fs::remove_file(&record).unwrap();
    assert!(mid("3", &[]), "the record set aside is of before");

    // With a feature it is another unit.
    assert!(mid("3", &["--cfg", "feature=\"more\""]));
    assert_ne!(read()["unit_key"], first["unit_key"]);
    let _ = fs::remove_dir_all(&temp_dir);
}
