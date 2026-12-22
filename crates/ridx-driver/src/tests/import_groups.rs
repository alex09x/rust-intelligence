/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The path of a grouped import before its braces: the uses the index has of its modules and enums.

use super::*;

/// `use a::b::{C, D}`: the module or the enum before the braces is a use of it, each segment once.
#[test]
fn test_driver_records_the_path_before_an_import_group() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let temp_dir = std::env::temp_dir().join(format!("ridx_driver_import_groups_{}", std::process::id()));
    let ws_dir = temp_dir.join("ws_ig");
    fs::create_dir_all(&ws_dir).unwrap();
    let src_file = ws_dir.join("lib.rs");
    let code = "pub mod a {\n    pub mod b {\n        pub struct C;\n        pub enum E { X, Y }\n    }\n}\n\
use a::{b};\n\
use crate::a::b::{C, E};\n\
use E::{X, Y};\n\
pub fn f(_: C, _: b::C) -> [E; 2] { [X, Y] }\n";
    fs::write(&src_file, code).unwrap();
    let out_dir = temp_dir.join("out");
    fs::create_dir_all(out_dir.join(".deps")).unwrap();
    let sysroot = std::process::Command::new("rustc").args(["--print", "sysroot"]).output().unwrap();
    let sysroot = String::from_utf8_lossy(&sysroot.stdout).trim().to_string();
    let rmeta = temp_dir.join("libws_ig.rmeta");
    let args = ["rustc", src_file.to_str().unwrap(), "--crate-name", "ws_ig", "--crate-type", "lib", "--edition=2021", "--emit=metadata", "-o", rmeta.to_str().unwrap()];
    let args: Vec<String> = args.into_iter().chain(["--sysroot", sysroot.as_str()]).map(str::to_string).collect();
    let mut env = DriverEnv::for_test(&out_dir);
    env.manifest_dir = Some(ws_dir.clone());
    env.pkg_version = "0.1.0".to_string();
    assert!(run_driver_with_env(args, env).is_ok());

    let out_ridx = fs::read_dir(&out_dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.extension().is_some_and(|ext| ext == "ridx")).expect("expected .ridx index");
    let reader = ridx_format::IndexReader::open(&out_ridx).unwrap();
    let on = |line: u32, path: &str| -> Vec<u32> {
        let refs = reader.references().iter().filter(|r| r.span().start_line() == line && reader.get_str(r.target_path_offset()) == path);
        refs.map(|r| r.span().start_col()).collect()
    };
    assert_eq!(on(7, "a"), [5]);
    assert_eq!((on(8, "a"), on(8, "a::b")), (vec![12], vec![15]));
    assert_eq!(on(9, "a::b::E"), [5]);
    let _ = fs::remove_dir_all(&temp_dir);
}
