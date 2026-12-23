/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! An item at the root that is named like a crate is recorded as other crates name it. In the crate `config`,
//! `config::load` was the module's function in the index of the crate and the root's function in every other index. In a
//! crate that uses `config` and has a module of that name, it was a function of either.

use super::*;

type Reader = ridx_format::IndexReader<Vec<u8>>;

/// Compiles `code` as the crate `name` in `dir`, with the libraries `externs` of the same folder, and opens its index.
fn index_of(dir: &Path, name: &str, crate_type: &str, code: &str, externs: &[&str]) -> Reader {
    let src_dir = dir.join(format!("{name}_{crate_type}"));
    let out_dir = src_dir.join("out");
    fs::create_dir_all(out_dir.join(".deps")).unwrap();
    let src = src_dir.join("main.rs");
    fs::write(&src, code).unwrap();
    let sysroot = std::process::Command::new("rustc").args(["--print", "sysroot"]).output().unwrap();
    let library = |name: &str| dir.join(format!("lib{name}.rmeta")).display().to_string();
    let output = if crate_type == "lib" { library(name) } else { src_dir.join("out.rmeta").display().to_string() };
    let mut args: Vec<String> =
        ["rustc", &src.display().to_string(), "--crate-name", name, "--crate-type", crate_type, "--edition=2021", "--emit=metadata", "-o", &output, "--sysroot"]
            .into_iter()
            .chain([String::from_utf8_lossy(&sysroot.stdout).trim()])
            .map(str::to_string)
            .collect();
    args.extend(externs.iter().map(|e| format!("--extern={e}={}", library(e))));
    let mut env = DriverEnv::for_test(&out_dir);
    env.manifest_dir = Some(src_dir);
    assert!(run_driver_with_env(args, env).is_ok(), "{name} compiles");
    let index = fs::read_dir(&out_dir).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "ridx")).expect("an index");
    Reader::from_buffer(fs::read(index).unwrap()).unwrap()
}

fn paths(reader: &Reader) -> Vec<&str> {
    let mut all: Vec<&str> = reader.definitions().iter().map(|d| reader.get_str(d.path_offset())).collect();
    all.sort_unstable();
    all
}

/// The paths the names on `line` refer to, from left to right.
fn named_on(reader: &Reader, line: u32) -> Vec<&str> {
    let mut found: Vec<(u32, &str)> =
        reader.references().iter().filter(|r| r.span().start_line() == line).map(|r| (r.span().start_col(), reader.get_str(r.target_path_offset()))).collect();
    found.sort_unstable();
    found.into_iter().map(|(_, path)| path).collect()
}

const CONFIG: &str = "pub mod config {
    #[derive(Clone)]
    pub struct Config { pub size: u32 }
    impl Config { pub fn new() -> Config { Config { size: 1 } } }
    pub fn load() -> Config { Config::new() }
}
mod reader {
    use crate::config::Config;
    impl Config { pub fn read(&self) -> u32 { self.size } }
    pub fn read() -> Config { super::config::load() }
}
pub use config::Config;
pub fn load() -> config::Config { crate::config::load() }
pub fn all() -> Vec<config::Config> { let one = reader::read(); vec![one] }
";

#[test]
fn test_a_module_named_like_its_crate_is_recorded_with_the_crate_in_front() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let dir = std::env::temp_dir().join(format!("ridx_driver_like_the_crate_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let config = index_of(&dir, "config", "lib", CONFIG, &[]);

    let all = paths(&config);
    for path in ["", "load", "all", "reader", "reader::read", "config::config", "config::config::load", "config::config::Config", "config::config::Config::size"] {
        assert!(all.contains(&path), "{path:?} in {all:?}");
    }
    assert!(all.contains(&"<config::config::Config as core::clone::Clone>::clone"), "{all:?}");
    // Every path that starts with the name of the crate starts at its root.
    let relative: Vec<&&str> = all.iter().filter(|p| **p == "config" || p.contains("config::") && !p.contains("config::config")).collect();
    assert!(relative.is_empty(), "{relative:?}");

    assert_eq!(named_on(&config, 13), ["config::config", "config::config::Config", "", "config::config", "config::config::load"]);
    let of_module: Vec<&str> = config.find_definitions_by_owner("config::config").into_iter().map(|d| config.get_str(d.name_offset())).collect();
    assert!(of_module.contains(&"load") && of_module.contains(&"Config"), "{of_module:?}");
    let import = config.definitions().iter().find(|d| config.get_str(d.path_offset()) == "Config").expect("the re-export");
    assert_eq!(config.get_str(import.sig_offset()), "config::config::Config");
    let types: Vec<&str> = config.types().iter().map(|t| config.get_str(t.type_offset())).collect();
    assert!(types.contains(&"config::config::Config") && !types.contains(&"config::Config"), "{types:?}");

    // Another crate names the same items the same way.
    let app = index_of(&dir, "app", "lib", "pub fn size() -> u32 {\n    config::load().size +\n    config::config::load().size\n}\n", &["config"]);
    assert_eq!(named_on(&app, 2), ["config", "config::load", "config::config::Config::size"]);
    assert_eq!(named_on(&app, 3), ["config", "config::config", "config::config::load", "config::config::Config::size"]);
    let _ = fs::remove_dir_all(&dir);
}

const APP: &str = "mod config {
    pub struct Config(pub crate::config_like::Unit);
    pub fn load() -> Config { Config(crate::config_like::Unit) }
    pub mod parts { pub fn all() -> u32 { 1 } }
}
mod config_like { pub struct Unit; }
pub fn own() -> crate::config::Config { crate::config::load() }
pub fn other() -> ::config::config::Config { ::config::load() }
pub fn log() -> u32 { crate::config::parts::all() }
";

#[test]
fn test_a_module_named_like_a_crate_it_uses_is_recorded_with_its_own_crate_in_front() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let dir = std::env::temp_dir().join(format!("ridx_driver_like_a_dependency_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    index_of(&dir, "config", "lib", CONFIG, &[]);
    let app = index_of(&dir, "app", "lib", APP, &["config"]);

    let all = paths(&app);
    for path in ["app::config", "app::config::Config", "app::config::load", "app::config::parts::all", "config_like::Unit", "own", "other", "log"] {
        assert!(all.contains(&path), "{path:?} in {all:?}");
    }
    assert!(!all.iter().any(|p| *p == "config" || p.starts_with("config::")), "{all:?}");
    assert_eq!(named_on(&app, 7), ["", "app::config", "app::config::Config", "", "app::config", "app::config::load"]);
    assert_eq!(named_on(&app, 8), ["config", "config::config", "config::config::Config", "config", "config::load"]);
    let signature = |name: &str| app.get_str(app.find_definition_by_path(name).unwrap().sig_offset());
    // The type of the other crate is shown at the place it is exported at.
    assert_eq!((signature("own"), signature("other")), ("fn() -> app::config::Config", "fn() -> config::Config"));

    // Without the crate nothing is mixed up, and the paths are relative.
    let alone = index_of(&dir, "alone", "lib", &APP.replace("::config::config::Config { ::config::load() }", "u32 { 1 }"), &[]);
    let all = paths(&alone);
    assert!(all.contains(&"config::load") && all.contains(&"config::parts::all") && !all.iter().any(|p| p.starts_with("alone::")), "{all:?}");

    // `extern crate` and `use` name the crate itself.
    let user = index_of(&dir, "user", "lib", "pub extern crate config;\nextern crate alloc;\npub fn size() -> u32 {\n    config::load().size\n}\n", &["config"]);
    let all = paths(&user);
    assert!(all.contains(&"config") && all.contains(&"alloc") && !all.iter().any(|p| p.starts_with("user::")), "{all:?}");
    assert_eq!(named_on(&user, 4), ["config", "config::load", "config::config::Config::size"]);
    let _ = fs::remove_dir_all(&dir);
}

/// A program and the library next to it have one name: what the program takes from the library is not its own.
#[test]
fn test_a_library_named_like_the_program_keeps_its_paths() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let dir = std::env::temp_dir().join(format!("ridx_driver_program_and_library_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    index_of(&dir, "tool", "lib", "pub struct Tool;\npub fn run() {}\n", &[]);
    let code = "trait Show { fn show(&self); }\nimpl Show for tool::Tool { fn show(&self) {} }\nfn main() { tool::run(); }\n";
    let program = index_of(&dir, "tool", "bin", code, &["tool"]);
    let all = paths(&program);
    assert!(all.contains(&"<tool::Tool as Show>::show"), "{all:?}");
    assert_eq!(named_on(&program, 3), ["tool", "tool::run"]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_a_macro_and_an_import_named_like_their_crate() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let dir = std::env::temp_dir().join(format!("ridx_driver_macro_like_the_crate_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let code = "#[macro_export]\nmacro_rules! emit { ($e:expr) => { $e }; }\nmod parts { pub fn pick() {} }\npub use parts::pick as pick;\npub fn two() -> u32 { emit!(1) + crate::emit!(1) }\n";
    let emit = index_of(&dir, "emit", "lib", code, &[]);
    let all = paths(&emit);
    assert!(all.contains(&"emit::emit") && !all.contains(&"emit"), "{all:?}");
    assert_eq!(named_on(&emit, 5).into_iter().filter(|p| p.contains("emit")).collect::<Vec<_>>(), ["emit::emit", "emit::emit"]);

    let pick = index_of(&dir, "pick", "lib", "mod parts { pub fn pick() {} }\npub use parts::pick;\n", &[]);
    let all = paths(&pick);
    assert!(all.contains(&"pick::pick") && all.contains(&"parts::pick") && !all.contains(&"pick"), "{all:?}");
    let _ = fs::remove_dir_all(&dir);
}
