/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Notes: generic arguments at calls and memory layouts at names, in rust-analyzer's wording.

use super::*;
use ridx_format::{NOTE_CALL_ARGS, NOTE_LAYOUT};

/// The index the driver writes for a library with `code`, and the id of its file in it.
fn index_of(name: &str, code: &str) -> (ridx_format::IndexReader<impl AsRef<[u8]>>, u32) {
    let temp_dir = std::env::temp_dir().join(format!("ridx_driver_{name}_{}", std::process::id()));
    let ws_dir = temp_dir.join("ws_notes");
    fs::create_dir_all(&ws_dir).unwrap();
    let src_file = ws_dir.join("lib.rs");
    fs::write(&src_file, code).unwrap();
    let out_dir = temp_dir.join("out");
    fs::create_dir_all(out_dir.join(".deps")).unwrap();
    let rmeta_file = temp_dir.join("libws_notes.rmeta");
    let sysroot = std::process::Command::new("rustc").args(["--print", "sysroot"]).output().unwrap();
    let args = vec![
        "rustc".to_string(),
        src_file.to_str().unwrap().to_string(),
        "--crate-name".to_string(),
        "ws_notes".to_string(),
        "--crate-type".to_string(),
        "lib".to_string(),
        "--edition=2021".to_string(),
        "--emit=metadata".to_string(),
        "-o".to_string(),
        rmeta_file.to_str().unwrap().to_string(),
        "--sysroot".to_string(),
        String::from_utf8_lossy(&sysroot.stdout).trim().to_string(),
    ];
    let mut env = DriverEnv::for_test(&out_dir);
    env.manifest_dir = Some(ws_dir.clone());
    env.pkg_version = "0.1.0".to_string();
    assert!(run_driver_with_env(args, env).is_ok());

    let out_ridx = fs::read_dir(&out_dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.extension().is_some_and(|ext| ext == "ridx")).expect("expected .ridx index");
    let reader = ridx_format::IndexReader::open(&out_ridx).unwrap();
    let file_id = reader.find_file_id("lib.rs").or_else(|| reader.find_file_id(src_file.to_str().unwrap())).expect("file id");
    let _ = fs::remove_dir_all(&temp_dir);
    (reader, file_id)
}

#[test]
fn test_driver_writes_call_args_and_layout_notes() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let code = "pub struct Circle {\n    pub radius: f64,\n}\n\
pub fn render<T: std::fmt::Display>(value: &T) -> String {\n    format!(\"{value}\")\n}\n\
pub fn run() -> usize {\n    let names: Vec<String> = Vec::new();\n    render(&1.5f64).len() + names.len()\n}\n";
    let extra = r#"
pub fn calls() {
    let mut total = 0;
    let mut add = |(_, value): (i32, i32), amount: i32| total += value + amount;
    add((0, 1), 2);
    let iter = [1, 2].into_iter().map(|n| n > 0);
    let _ = iter.count();
}
"#;
    let (reader, file_id) = index_of("notes", &format!("{code}{extra}"));
    let all: Vec<(u32, u32, u32, &str)> = reader.notes().iter().map(|n| (n.span().start_line(), n.span().start_col(), n.kind(), reader.get_str(n.text_offset()))).collect();
    let has = |kind, text| all.iter().any(|n| n.2 == kind && n.3 == text);
    assert!(has(ridx_format::NOTE_CLOSURE_PARAMS, ",amount"), "{all:?}");
    assert!(has(ridx_format::NOTE_INLAY_TYPE, "impl FnMut((i32, i32), i32)"), "{all:?}");
    assert!(has(ridx_format::NOTE_INLAY_TYPE, "impl Iterator<Item = bool>"), "{all:?}");
    assert_eq!(reader.note_at(file_id, 1, 12, NOTE_LAYOUT), Some("size = 8, align = 0x8, no Drop"), "struct layout; notes: {all:?}");
    assert_eq!(reader.note_at(file_id, 2, 9, NOTE_LAYOUT), Some("size = 8, align = 0x8, offset = 0x0, no Drop"), "field layout; notes: {all:?}");
    assert_eq!(reader.note_at(file_id, 9, 5, NOTE_CALL_ARGS), Some("`T` = `f64`"), "free fn call; notes: {all:?}");
    assert_eq!(reader.note_at(file_id, 8, 35, NOTE_CALL_ARGS), Some("`T` = `String`"), "associated fn call; notes: {all:?}");
    assert_eq!(reader.note_at(file_id, 8, 9, NOTE_LAYOUT), Some("size = 24 (0x18), align = 0x8, needs Drop"), "binding layout; notes: {all:?}");
}

/// `core` has such structures for AArch64. The driver stopped at one, so with `-Zbuild-std` a workspace had no index there.
#[cfg(target_arch = "aarch64")]
#[test]
fn test_a_field_without_a_place_in_the_layout_has_a_note() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let vector = "#![feature(rustc_attrs)]\n#![allow(internal_features)]\n#[rustc_scalable_vector(4)]\npub struct One(i32);\n";
    let (reader, file_id) = index_of("vectors", &format!("{vector}#[rustc_scalable_vector]\npub struct Two(One, One);\n"));
    let offset = |column| reader.note_at(file_id, 6, column, NOTE_LAYOUT).map(|text| text.contains("offset"));
    assert_eq!((offset(12), offset(16), offset(21)), (Some(false), Some(true), Some(false)));
}
