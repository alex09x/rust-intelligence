/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A library that only targets behind features use is recorded beside the index, not in it.

use super::*;

#[test]
fn test_driver_records_a_library_beside_the_index() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let temp_dir = std::env::temp_dir().join(format!("ridx_driver_extra_library_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    let (ws, out, libs) = (temp_dir.join("ws"), temp_dir.join("out"), temp_dir.join("libs"));
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&libs).unwrap();
    let ws = ws.canonicalize().unwrap();
    let more = ws.join("more.rs");
    fs::write(ws.join("mid.rs"), "#[cfg(feature = \"more\")]\npub mod more;\n").unwrap();
    fs::write(&more, "pub fn deep() {}\n").unwrap();
    fs::write(ws.join("app.rs"), "pub fn app() {\n    mid::more::deep();\n}\n").unwrap();
    let sysroot = std::process::Command::new("rustc").args(["--print", "sysroot"]).output().unwrap();
    let sysroot = String::from_utf8_lossy(&sysroot.stdout).trim().to_string();
    let compile = |name: &str, unit: &str, options: &[&str], record_only: bool| {
        let (source, libs) = (ws.join(format!("{name}.rs")).display().to_string(), libs.display().to_string());
        let (file, id) = (format!("extra-filename=-{unit}"), format!("metadata={unit}"));
        let args = ["rustc", &source, "--crate-name", name, "--crate-type", "lib", "--emit=metadata", "--out-dir", &libs, "-C", &file, "-C", &id, "--sysroot", &sysroot];
        let env = DriverEnv { manifest_dir: Some(ws.clone()), record_only, ..DriverEnv::for_test(&out) };
        run_driver_with_env(args.iter().chain(options).map(|arg| arg.to_string()).collect(), env)
    };
    assert!(compile("mid", "1", &[], false).is_ok());
    let with_more = ["--cfg", "feature=\"more\""];
    assert!(compile("mid", "2", &with_more, true).is_ok());
    let library = format!("mid={}", libs.join("libmid-2.rmeta").display());
    assert!(compile("app", "3", &["--extern", &library], false).is_ok());

    let read = |path: PathBuf| serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap();
    let extra = out.join(ridx_format::EXTRA_DIR).join(".deps");
    let recorded = || read(extra.join("mid-2.json"));
    let record = recorded();
    assert_eq!((&record["enabled_features"], &record["target_kind"]), (&serde_json::json!(["more"]), &serde_json::json!("lib")));
    assert_eq!(record["own_sources"], serde_json::json!([ws.join("mid.rs"), more]));
    assert!(record.get("object_path").is_none() && record["file_hashes"][more.to_str().unwrap()].is_u64(), "{record}");
    assert_eq!(fs::read_dir(&extra).unwrap().count(), 1, "one name");
    assert!(!out.join("mid-2.ridx").exists() && !out.join(".deps/mid-2.json").exists());

    // Not the one of its name, which has not the module.
    let app = read(out.join(".deps/app-3.json"));
    assert_ne!(record["unit_key"], read(out.join(".deps/mid.json"))["unit_key"]);
    assert_eq!((&app["extern_units"]["mid"], &app["extern_units"]["mid-2"]), (&record["unit_key"], &record["unit_key"]));
    let index = ridx_format::IndexReader::open(out.join("app-3.ridx")).unwrap();
    let units: Vec<&str> = index.references().iter().filter(|r| index.get_str(r.target_path_offset()).ends_with("deep")).map(|r| index.target_unit(r)).collect();
    assert_eq!(units, [record["unit_key"].as_str().unwrap()]);

    // With errors too: the next compile starts from this text.
    fs::write(&more, "pub fn deep() -> u8 {}\n").unwrap();
    assert!(compile("mid", "2", &with_more, true).is_err());
    let with_errors = recorded();
    assert!(with_errors["generation"].as_str().unwrap().ends_with("-errors"), "{with_errors}");
    assert_ne!(with_errors["file_hashes"][more.to_str().unwrap()], record["file_hashes"][more.to_str().unwrap()]);
    let _ = fs::remove_dir_all(&temp_dir);
}
