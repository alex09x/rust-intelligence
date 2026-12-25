/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What targets behind features use of crates outside the workspace (issue #137). The index had no shard of a crate that only they use,
//! and none of the builds that their checks have of the others, with more features or fewer.

use super::failed_build_tests::write;
use super::lsp_server::{place, Server};
use super::sample::{package, with_each_builder, Sample};
use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::IndexBuilder;
use ridx_format::WorkspaceIndex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::SystemTime;

const TOOL: &str = "fn main() {
    let command = args::parse();
    let code = command.run() + common::usual() + shared::plain() + app::upper();
    std::process::exit(code as i32);
}
";
const DIAL: &str = "fn main() {
    let socket = shared::net::connect();
    let port = socket.port + common::usual();
    println!(\"{port}\");
}
";

/// The files of packages as Cargo unpacks them: `args` gives the items of `args_builder`, and `shared` has a module more with a feature.
const UNPACKED: [(&str, &str); 6] = [
    ("args/src/lib.rs", "pub use args_builder::Command;\npub fn parse() -> Command {\n    Command { name: String::new() }\n}\n"),
    ("args_builder/src/lib.rs", "pub struct Command {\n    pub name: String,\n}\nimpl Command {\n    pub fn run(&self) -> u32 {\n        1\n    }\n}\n"),
    ("shared/src/lib.rs", "#[cfg(feature = \"net\")]\npub mod net;\npub fn plain() -> u32 {\n    1\n}\n"),
    ("shared/src/net.rs", "pub use wire::Socket;\npub fn connect() -> Socket {\n    Socket { port: 1 }\n}\n"),
    ("wire/src/lib.rs", "pub struct Socket {\n    pub port: u32,\n}\n"),
    ("common/src/lib.rs", "pub fn usual() -> u32 {\n    1\n}\n#[cfg(feature = \"extra\")]\npub fn extra() -> u32 {\n    2\n}\n"),
];

/// A program that needs `args`, and an example that needs `shared` with its feature. The other package has `common` with a feature more.
fn sample(dir: &TestDir, driver: &Path, builder: IndexBuilder) -> Sample {
    let sample = Sample::new(dir, driver, builder, &[]);
    let registry = format!("{builder}-home/.cargo/registry/src/index.example-0");
    let unpacked = |file: &str, text: &str| write(&dir.0, &format!("{registry}/{file}"), text);
    UNPACKED.iter().for_each(|(file, text)| unpacked(file, text));
    for (name, rest) in [
        ("args", "[dependencies]\nargs_builder = { path = \"../args_builder\" }\n"),
        ("args_builder", ""),
        ("shared", "[features]\nnet = [\"dep:wire\"]\n[dependencies]\nwire = { path = \"../wire\", optional = true }\n"),
        ("wire", ""),
        ("common", "[features]\nextra = []\n"),
    ] {
        unpacked(&format!("{name}/Cargo.toml"), &package(name, rest));
    }
    let uses = |name: &str, more: &str| format!("{name} = {{ path = \"../../{registry}/{name}\"{more} }}\n");
    let of_app = uses("args", ", optional = true") + &uses("shared", "") + &uses("common", "");
    let targets = "[[bin]]\nname = \"tool\"\nrequired-features = [\"cli\"]\n[[example]]\nname = \"dial\"\nrequired-features = [\"online\"]\n";
    let app = package("app", &format!("[features]\ncli = [\"dep:args\"]\nonline = [\"shared/net\"]\n[dependencies]\n{of_app}{targets}"));
    let other = package("other", &format!("[dependencies]\n{}", uses("common", ", features = [\"extra\"]")));
    for (file, text) in [
        ("Cargo.toml", "[workspace]\nresolver = \"2\"\nmembers = [\"app\", \"other\"]\n"),
        ("app/Cargo.toml", &app),
        ("app/src/lib.rs", "pub fn upper() -> u32 {\n    shared::plain() + common::usual()\n}\n"),
        ("app/src/bin/tool.rs", TOOL),
        ("app/examples/dial.rs", DIAL),
        ("other/Cargo.toml", &other),
        ("other/src/lib.rs", "pub fn other() -> u32 {\n    common::extra()\n}\n"),
    ] {
        write(&sample.ws, file, text);
    }
    sample
}

/// The dependencies in the published index with their features, `*` behind those that it has for targets behind features alone.
fn dependencies(sample: &Sample) -> String {
    let manifest: Value = serde_json::from_slice(&fs::read(sample.ws.join("target/ridx/ridx_manifest.json")).unwrap()).unwrap();
    let records: Vec<Value> =
        fs::read_dir(sample.variant().unwrap().join(".deps")).unwrap().map(|entry| serde_json::from_slice(&fs::read(entry.unwrap().path()).unwrap()).unwrap()).collect();
    let mut said = Vec::new();
    let mut held = BTreeSet::new();
    for of in manifest["dependency_shards"].as_array().unwrap() {
        let is_guest = records.iter().any(|record| record["unit_key"] == of["unit_key"] && record["behind_features"] == true);
        let features: Vec<&str> = of["enabled_features"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        said.push(format!("{}{}{}", of["name"].as_str().unwrap(), features.iter().map(|feature| format!("+{feature}")).collect::<String>(), if is_guest { "*" } else { "" }));
        held.extend(std::iter::once(&of["unit_key"]).chain(of["stands_for"].as_array().into_iter().flatten()).filter_map(Value::as_str));
    }
    // Each unit names builds that the index has, or that one of it stands for.
    held.extend(records.iter().filter_map(|record| record["unit_key"].as_str()));
    for record in &records {
        for (name, unit) in record["extern_units"].as_object().unwrap() {
            assert!(held.contains(unit.as_str().unwrap()), "{} names a `{name}` that is not in the index: {said:?}", record["name"]);
        }
    }
    said.sort();
    said.join(" ")
}

/// Where the names behind `|` lead that the targets use.
fn check(sample: &Sample, case: &str) {
    let index = WorkspaceIndex::open(sample.variant().unwrap()).unwrap();
    for (file, mark, leads_to) in [
        ("app/src/bin/tool.rs", "args::|parse()", "args/src/lib.rs:2 in args"),
        ("app/src/bin/tool.rs", "command.|run()", "args_builder/src/lib.rs:5 in args_builder"),
        ("app/src/bin/tool.rs", "common::|usual()", "common/src/lib.rs:1 in common"),
        ("app/src/bin/tool.rs", "shared::|plain()", "shared/src/lib.rs:3 in shared"),
        ("app/examples/dial.rs", "net::|connect()", "shared/src/net.rs:2 in shared"),
        ("app/examples/dial.rs", "socket.|port", "wire/src/lib.rs:2 in wire"),
        ("app/examples/dial.rs", "common::|usual()", "common/src/lib.rs:1 in common"),
    ] {
        let path = sample.ws.join(file);
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let (line, character) = place(&text, mark);
        let found = index.find_definition_at(path.to_str().unwrap(), line + 1, character + 1).unwrap_or_else(|| panic!("{case}: nothing at {mark} in {file}"));
        let of = found.reader_idx.map(|reader| index.readers()[reader].crate_name());
        let found = format!("{}:{} in {}", found.resolved_path().display().to_string().replace('\\', "/"), found.start_line, of.unwrap_or_default());
        assert!(found.ends_with(leads_to), "{case}: {mark} in {file} leads to {found}");
    }
}

/// The files that Cargo compiled of `krate`, with the times.
fn compiled(sample: &Sample, krate: &str) -> BTreeSet<(PathBuf, SystemTime)> {
    let (mut found, mut dirs) = (BTreeSet::new(), vec![sample.ws.join("target/ridx_cargo")]);
    while let Some(dir) = dirs.pop() {
        for path in fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()) {
            let is_it = path.file_name().unwrap().to_string_lossy().starts_with(&format!("lib{krate}-"));
            if path.is_dir() {
                dirs.push(path);
            } else if is_it {
                found.insert((path.clone(), fs::metadata(&path).unwrap().modified().unwrap()));
            }
        }
    }
    found
}

#[test]
fn test_the_index_has_what_targets_behind_features_use() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_gated_dependencies");
    let _env = [EnvGuard::set("MITTS_CACHE_DIR", dir.0.join("mitts")), EnvGuard::set("RUSTC_WRAPPER", "")];
    with_each_builder(|builder| {
        let sample = sample(&dir, &driver, builder);
        let read = |file: &str| fs::read_to_string(sample.ws.join(file)).unwrap();
        let (app, other) = (read("app/Cargo.toml"), read("other/Cargo.toml"));
        let guests = "args* args_builder* common+extra shared shared+net* wire*";
        let save = |case: &str, edits: &[(&str, &str)], by_builder: bool, expected: &str| {
            assert_eq!(sample.save(edits), by_builder, "with {builder}, {case}: whether the builder ran");
            assert_eq!(dependencies(&sample), expected, "with {builder}, {case}");
            check(&sample, &format!("with {builder}, {case}"));
        };
        save("new", &[], true, guests);
        save("a save of the program", &[("app/src/bin/tool.rs", &format!("{TOOL}// Saved.\n"))], false, guests);
        save("a save of the library", &[("app/src/lib.rs", "pub fn upper() -> u32 {\n    common::usual()\n}\n")], false, guests);

        // Another variant: Cargo finds these crates compiled.
        let before = compiled(&sample, "args");
        let error = TOOL.replace("command.run()", "command.run() + missing");
        save("another version, and an error", &[("other/Cargo.toml", &other.replace("0.1.0", "0.1.1")), ("app/src/bin/tool.rs", &error)], true, guests);
        assert!(builder == IndexBuilder::Mitts || (before == compiled(&sample, "args") && !before.is_empty()), "it compiled `args` again");
        save("the error mended", &[("app/src/bin/tool.rs", TOOL)], false, guests);

        let by_default = app.replace("[features]\n", "[features]\ndefault = [\"cli\"]\n");
        save("the feature is on for all", &[("app/Cargo.toml", &by_default)], true, "args args_builder common+extra shared shared+net* wire*");
        fs::remove_dir_all(sample.ws.join("target/ridx")).unwrap();
        save("it is off, and the index is gone", &[("app/Cargo.toml", &app)], true, guests);

        fs::remove_file(sample.ws.join("app/src/bin/tool.rs")).unwrap();
        let without = app.replace("[[bin]]\nname = \"tool\"\nrequired-features = [\"cli\"]\n", "");
        save("no program", &[("app/Cargo.toml", &without)], true, "common+extra shared shared+net* wire*");
    });
}

/// Nothing was known in new text of a crate that was there with other features.
#[test]
fn test_new_text_in_targets_behind_features() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_gated_new_text");
    let _env = EnvGuard::set("RUSTC_WRAPPER", "");
    let sample = sample(&dir, &driver, IndexBuilder::Cargo);
    assert!(sample.save(&[]));
    let mut server = Server::start(&sample.ws);
    for (file, saved, added, of_new) in [
        ("app/src/bin/tool.rs", TOOL, "    let new = args::parse();\n    let usual = common::usual();\n    let plain = shared::plain();\n", ": Command"),
        ("app/examples/dial.rs", DIAL, "    let new = shared::net::connect();\n    let usual = common::usual();\n    let plain = shared::plain();\n", ": Socket"),
    ] {
        let uri = server.open_with(&sample.ws.join(file), &saved.replacen("{\n", &format!("{{\n{added}"), 1));
        let range = json!({ "start": { "line": 1, "character": 0 }, "end": { "line": 3, "character": 99 } });
        let answer = server.send(json!({ "method": "textDocument/inlayHint", "params": { "textDocument": { "uri": uri }, "range": range } }));
        let label =
            |hint: &Value| hint["label"].as_str().map_or_else(|| hint["label"].as_array().unwrap().iter().map(|part| part["value"].as_str().unwrap()).collect(), str::to_string);
        let hints: Vec<String> = answer["result"].as_array().into_iter().flatten().map(label).collect();
        assert_eq!(hints, [of_new, ": u32", ": u32"], "{file}: {answer}");
    }
}
