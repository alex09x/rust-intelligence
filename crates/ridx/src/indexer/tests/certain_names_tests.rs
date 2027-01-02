/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a name leads to in a crate that is known by its texts can be up to the configuration, the manifests and the macros around it. Where these leave it open
//! it is told, and where they do not the answer has it.

use super::asked_workspace::{package, Workspace};
use super::certain_uses_tests::{possible, workspace, ABOVE, BASE, BOTH, FOR_TESTS, LIB};
use super::*;
use serde_json::{json, Value};

const SIDE: &str = "side/src/lib.rs";
const TARGET: &str = "pub fn |target";

/// The edits of a rename to `goal`, and what was shown with it.
pub(super) fn rename(ws: &mut Workspace, file: &str, mark: &str) -> (Vec<String>, Vec<String>) {
    ws.server.shown.clear();
    let (line, character) = super::lsp_server::place(&ws.texts[file], mark);
    let params = json!({ "textDocument": { "uri": ws.uri(file) }, "position": { "line": line, "character": character }, "newName": "goal" });
    let answer = ws.server.send(json!({ "method": "textDocument/rename", "params": params }));
    assert!(!answer["error"].is_object(), "{answer}");
    let edits = answer["result"]["changes"].as_object().into_iter().flatten();
    let edits = edits.flat_map(|(uri, edits)| edits.as_array().unwrap().iter().map(move |edit| json!({ "uri": uri, "range": edit["range"] })));
    (ws.places(&Value::from(edits.collect::<Vec<_>>())), ws.server.shown.clone())
}

/// A workspace that patches `ridx-twice` with the member in `base`, and has the published one in `vendor`.
fn patched(name: &str, patch: &str, rest: &str, above: &str) -> Option<Workspace> {
    let root = format!("[workspace]\nresolver = \"2\"\nmembers = [\"above\", \"base\", \"middle\"]\n{patch}\nridx-twice = {{ path = \"base\" }}\n");
    let published = package("ridx-twice", "").replace("0.1.0", "1.0.0");
    let of = |name: &str, version: &str, rest: &str| format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n{rest}\n");
    let (has_both, registry) = (!rest.is_empty(), "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n");
    let uses =
        if has_both { "dependencies = [\n \"ridx-twice 0.1.0\",\n \"ridx-twice 1.0.0\",\n \"middle\",\n]\n" } else { "dependencies = [\n \"ridx-twice\",\n \"middle\",\n]\n" };
    let published_there = if has_both { of("ridx-twice", "1.0.0", registry) } else { String::new() };
    let lock = ["version = 4\n\n".to_string(), of("above", "0.1.0", uses), of("ridx-twice", "0.1.0", ""), published_there, of("middle", "0.1.0", "")].concat();
    let more = [
        ("Cargo.toml", &*root),
        ("Cargo.lock", &*lock),
        ("base/Cargo.toml", &*package("ridx-twice", "")),
        (".cargo/config.toml", "[source.crates-io]\nreplace-with = \"vendored\"\n[source.vendored]\ndirectory = \"vendor\"\n"),
        ("vendor/ridx-twice/Cargo.toml", &*published),
        ("vendor/ridx-twice/.cargo-checksum.json", "{\"files\":{}}"),
        ("vendor/ridx-twice/src/lib.rs", "pub fn target() {}\n"),
    ];
    let rest = format!("[dependencies]\nmiddle = {{ path = \"../middle\" }}\nbase = {{ package = \"ridx-twice\", version = \"0.1\" }}\n{rest}");
    workspace(name, (BASE, above, &rest), &more)
}

/// Which package a name leads to is up to Cargo: two dependencies can have one package name, and one of them be a member.
#[test]
fn a_patched_package_beside_the_published_one() {
    let _lock = lock_indexer_test();
    let published = "published = { package = \"ridx-twice\", version = \"1\" }\n";
    let above = "pub fn usage() {\n    base::target();\n}\npub fn other() {\n    published::target();\n}\n";
    let Some(mut ws) = patched("ridx_names_patch", "[ patch . crates-io ]", published, above) else { return };
    assert_eq!(ws.at("references", LIB, TARGET), ["above/src/lib.rs:2:11", "base/src/lib.rs:1:8"]);
    assert_eq!(possible(&mut ws), Vec::<String>::new());
    assert_eq!(ws.callers(LIB, TARGET), ["usage"]);
    ws.server.open_with(&ws.root.join(ABOVE), above);
    assert_eq!(ws.at("definition", ABOVE, "base::|target"), ["base/src/lib.rs:1:8"]);
    assert_eq!(ws.at("definition", ABOVE, "published::|target"), Vec::<String>::new());
    let (edits, shown) = rename(&mut ws, LIB, TARGET);
    assert_eq!(edits, ["base/src/lib.rs:1:8"]);
    assert!(matches!(&shown[..], [one] if one.contains("above/src/lib.rs:2.")), "{shown:?}");
}

/// While Cargo cannot tell it, the name can be that of the member.
#[test]
fn a_patched_package_that_cargo_does_not_tell() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = patched("ridx_names_unsure", "[patch.crates-io]", "", "pub fn usage() {\n    base::target();\n}\n") else { return };
    // Nor can a run in the background write another one.
    std::fs::remove_dir_all(ws.root.join("vendor")).unwrap();
    std::fs::remove_file(ws.root.join("Cargo.lock")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(ws.at("references", LIB, TARGET), ["base/src/lib.rs:1:8"]);
    assert_eq!(possible(&mut ws), ["above/src/lib.rs:2:11"]);
    assert!(!ws.root.join("Cargo.lock").exists(), "a question writes no file");
}

/// Lets `middle` compile again, and makes the index anew.
fn heal(ws: &mut Workspace) {
    ws.write("middle/src/lib.rs", "pub fn middle() {}\n");
    ws.index();
}

/// Why the rename to `goal` is refused.
pub(super) fn refusal(ws: &mut Workspace, file: &str, mark: &str) -> String {
    let (line, character) = super::lsp_server::place(&ws.texts[file], mark);
    let params = json!({ "textDocument": { "uri": ws.uri(file) }, "position": { "line": line, "character": character }, "newName": "goal" });
    let answer = ws.server.send(json!({ "method": "textDocument/rename", "params": params }));
    answer["error"]["message"].as_str().unwrap_or_else(|| panic!("{answer}")).to_string()
}

/// Where an import has a condition, another configuration has what stands behind it: a `*`, or what is around the block.
#[test]
fn a_name_behind_a_conditional_import_is_not_certain() {
    let _lock = lock_indexer_test();
    let imports = [
        ("glob_of_std", "#[cfg(unix)]\nuse std::process::*;\n#[cfg(not(unix))]\nuse base::exit;\npub fn usage() {\n    exit(0);\n}\n"),
        ("glob", "#[cfg(not(unix))]\nuse std::process::exit;\n#[cfg(unix)]\nuse base::*;\npub fn usage() {\n    exit(0);\n}\n"),
        ("attribute", "#[cfg(unix)]\nuse std::process::exit;\n#[cfg_attr(unix, cfg(any()))]\nuse base::exit;\npub fn usage() {\n    exit(0);\n}\n"),
        ("block", "use std::process::exit;\npub fn usage() {\n    #[cfg(not(unix))]\n    use base::exit;\n\n    exit(0);\n}\n"),
        ("around", "use base::exit;\npub fn usage() {\n    #[cfg(not(unix))]\n    use std::process::exit;\n\n    exit(0);\n}\n"),
        ("module", "#[cfg(unix)]\nuse std::process::exit;\n#[cfg(not(unix))]\nuse by::exit;\npub fn usage() {\n    exit(0);\n}\nmod by {\n    pub use base::*;\n}\n"),
    ];
    for (name, above) in imports {
        let Some(mut ws) = workspace(&format!("ridx_names_{name}"), ("pub fn exit(_: i32) {}\n", above, BOTH), &[]) else { return };
        let found = ws.at("references", LIB, "pub fn |exit");
        assert!(!found.contains(&"above/src/lib.rs:6:5".to_string()), "{name}: {found:?}");
        assert!(possible(&mut ws).contains(&"above/src/lib.rs:6:5".to_string()), "{name}");
        assert_eq!(ws.callers(LIB, "pub fn |exit"), Vec::<String>::new(), "{name}");
        assert_eq!(ws.at("definition", ABOVE, "    |exit(0)"), Vec::<String>::new(), "{name}");
    }
    // Attributes that take nothing away, and a condition without another way.
    let above = "#[cfg_attr(docsrs, doc(cfg(feature = \"x\")))]\nuse base::exit;\n#[cfg(unix)]\nuse base::sure;\npub fn usage() {\n    exit(0);\n    sure();\n}\n";
    let Some(mut ws) = workspace("ridx_names_plain", ("pub fn exit(_: i32) {}\npub fn sure() {}\n", above, BOTH), &[]) else { return };
    assert_eq!((ws.callers(LIB, "pub fn |exit"), ws.callers(LIB, "pub fn |sure")), (vec!["usage".to_string()], vec!["usage".to_string()]));
}

/// The index has the library. What the tests of it alone bring in goes before that in their code.
#[test]
fn the_tests_of_a_library_can_import_something_else() {
    let _lock = lock_indexer_test();
    let imports = "#[cfg(not(test))]\nuse std::process::exit;\n#[cfg(test)]\nuse base::exit;\n";
    let above = format!("{imports}#[test]\nfn inside() {{\n    exit(0);\n}}\npub fn plain() {{\n    exit(1);\n}}\n#[cfg(test)]\nmod tests;\n");
    let more = [("above/src/tests.rs", "#[test]\nfn beside() {\n    super::exit(0);\n}\n")];
    let Some(mut ws) = workspace("ridx_names_tests", ("pub fn exit(_: i32) {}\npub trait Port {}\n", &above, FOR_TESTS), &more) else { return };
    let uses = ["above/src/lib.rs:4:11", "above/src/lib.rs:7:5", "above/src/tests.rs:3:12", "base/src/lib.rs:1:8"];
    assert_eq!(ws.at("references", LIB, "pub fn |exit"), uses);
    assert_eq!(ws.callers(LIB, "pub fn |exit"), ["beside", "inside"]);
    assert_eq!(ws.at("definition", ABOVE, "    |exit(0)"), ["base/src/lib.rs:1:8"]);
    // The other way round the library alone has it.
    let (test, not) = ("#[cfg(test)]", "#[cfg(not(test))]");
    let turned = above.replace(not, "#[cfg(other)]").replace(&format!("{test}\nuse"), &format!("{not}\nuse")).replace("#[cfg(other)]", test);
    let Some(mut ws) = workspace("ridx_names_library", ("pub fn exit(_: i32) {}\npub trait Port {}\n", &turned, FOR_TESTS), &more) else { return };
    assert_eq!(ws.callers(LIB, "pub fn |exit"), ["plain"]);
    assert_eq!(possible(&mut ws), Vec::<String>::new());
}

/// In code of both configurations neither import is certain, and in code of one the other does not count.
#[test]
fn imports_for_tests_in_a_crate_without_an_index() {
    let _lock = lock_indexer_test();
    let above = "#[cfg(not(test))]
use std::process::exit;
#[cfg(test)]
use base::exit;
pub fn both() {
    exit(0);
}
#[cfg(test)]
pub fn in_tests() {
    exit(1);
}
#[cfg(not(test))]
pub fn in_library() {
    exit(2);
}
";
    let Some(mut ws) = workspace("ridx_names_both", ("pub fn exit(_: i32) {}\n", above, BOTH), &[]) else { return };
    assert_eq!(ws.at("references", LIB, "pub fn |exit"), ["above/src/lib.rs:10:5", "above/src/lib.rs:4:11", "base/src/lib.rs:1:8"]);
    assert_eq!(possible(&mut ws), ["above/src/lib.rs:6:5"]);
    assert_eq!(ws.callers(LIB, "pub fn |exit"), ["in_tests"]);
}

/// A macro can have the name of one of the standard library.
#[test]
fn a_macro_is_known_by_what_gives_its_name() {
    let _lock = lock_indexer_test();
    let base = format!("{BASE}#[macro_export]\nmacro_rules! assert_ne {{\n    ($($e:tt)*) => {{}};\n}}\n");
    let calls = "pub fn usage() {\n    NAME!(base::target(), ());\n}\n";
    let cases = [
        ("macro_rules! stringify {\n    ($e:expr, ()) => { $e };\n}\n", "stringify", false),
        ("#[allow(unused_imports)]\nuse std::stringify as assert_eq;\n\n", "assert_eq", false),
        ("#[allow(unused_imports)]\nuse base::*;\n\n", "assert_ne", false),
        ("#[allow(unused_imports)]\nuse std::assert_eq;\n\n", "assert_eq", true),
        ("\n\n\n", "assert_eq", true),
    ];
    for (number, (before, name, is_certain)) in cases.into_iter().enumerate() {
        let above = format!("{before}{}", calls.replace("NAME", name));
        let Some(mut ws) = workspace(&format!("ridx_names_macro{number}"), (&base, &above, BOTH), &[]) else { return };
        let there = format!("above/src/lib.rs:5:{}", name.len() + 13);
        let of_above = |places: Vec<String>| places.into_iter().filter(|place| place.starts_with("above")).collect::<Vec<_>>();
        let (certain, maybe) = if is_certain { (vec![there], vec![]) } else { (vec![], vec![there]) };
        assert_eq!(of_above(ws.at("references", LIB, TARGET)), certain, "{before}");
        assert_eq!(possible(&mut ws), maybe, "{before}");
        assert_eq!(ws.callers(LIB, TARGET).len(), usize::from(is_certain), "{before}");
    }
    let Some(mut ws) = workspace("ridx_names_words", (BASE, "pub fn usage() {\n    stringify!(base::target());\n}\n", BOTH), &[]) else { return };
    assert_eq!(ws.at("references", LIB, TARGET), ["base/src/lib.rs:1:8"]);
    assert_eq!(possible(&mut ws), Vec::<String>::new());
}

/// What a `use … as` names stays as it is when the item behind it gets another name.
#[test]
fn a_rename_says_nothing_of_another_name_in_a_new_package() {
    let _lock = lock_indexer_test();
    let base = format!("{BASE}pub use target as alt;\n");
    let Some(mut ws) = workspace("ridx_names_late", (&base, "pub fn usage() {}\n", BOTH), &[]) else { return };
    ws.write("middle/src/lib.rs", "pub fn middle() {}\n");
    ws.index();
    ws.write("late/src/lib.rs", "pub fn late() {\n    base::alt();\n}\npub mod by {\n    use base::alt as target;\n    pub fn given() {\n        target();\n    }\n}\n");
    ws.write("late/Cargo.toml", &package("late", "[dependencies]\nbase = { path = \"../base\" }\n"));
    assert_eq!(rename(&mut ws, LIB, TARGET).1, Vec::<String>::new());
    let (_, shown) = rename(&mut ws, LIB, "as |alt");
    assert_eq!(shown, ["Some places were not renamed. No run has indexed the code yet, and `alt` may be the same there: late/src/lib.rs:2, late/src/lib.rs:5."]);
    ws.write("late/src/lib.rs", "pub fn late() {\n    base::alt();\n    base::target();\n}\n");
    let (_, shown) = rename(&mut ws, LIB, TARGET);
    assert_eq!(shown, ["Some places were not renamed. No run has indexed the code yet, and `target` may be the same there: late/src/lib.rs:3."]);
}

/// The library and its tests have one text, and a name in it can lead to another item in each.
#[test]
fn code_that_is_something_else_in_the_tests() {
    let _lock = lock_indexer_test();
    let uses = FOR_TESTS.replace("[dev-dependencies]", "side = { path = \"../side\" }\n[dev-dependencies]");
    let above = "#[cfg(test)]\nuse base::target;\n#[cfg(not(test))]\nuse side::target;\npub fn usage() {\n    target();\n}\npub fn other() {\n    usage();\n}\n";
    let more = [("side/Cargo.toml", &*package("side", "")), (SIDE, BASE)];
    let Some(mut ws) = workspace("ridx_names_shared", (BASE, above, &uses), &more) else { return };
    assert_eq!(ws.at("references", LIB, TARGET), ["above/src/lib.rs:2:11", "base/src/lib.rs:1:8"]);
    assert_eq!(possible(&mut ws), ["above/src/lib.rs:6:5"]);
    assert_eq!(ws.callers(LIB, TARGET), Vec::<String>::new());
    assert_eq!(possible(&mut ws), ["above/src/lib.rs:6:5"]);
    assert_eq!(ws.at("references", SIDE, TARGET), ["above/src/lib.rs:4:11", "above/src/lib.rs:6:5", "side/src/lib.rs:1:8"]);
    assert_eq!(ws.callers(SIDE, TARGET), ["usage"]);
    assert_eq!(ws.at("definition", ABOVE, "    |target"), ["side/src/lib.rs:1:8"]);
    for (file, mark) in [(LIB, TARGET), (SIDE, TARGET), (ABOVE, "    |target")] {
        let why = refusal(&mut ws, file, mark);
        assert!(why.contains("line 6 of") && why.contains("the tests"), "{why}");
    }
    // What is the same in both is renamed as ever.
    let edits = ["above/src/lib.rs:5:8", "above/src/lib.rs:9:5"].map(str::to_string).to_vec();
    assert_eq!(rename(&mut ws, ABOVE, "pub fn |usage"), (edits, vec![]));
    heal(&mut ws);
    assert_eq!(rename(&mut ws, LIB, TARGET).0.len(), 5);
}

/// What a path comes by can differ in the two builds too: an alias of a crate, a module, and what an import brings in from there.
#[test]
fn a_path_that_leads_elsewhere_in_the_tests() {
    let _lock = lock_indexer_test();
    let uses = FOR_TESTS.replace("[dev-dependencies]", "side = { path = \"../side\" }\n[dev-dependencies]");
    let more = [("side/Cargo.toml", &*package("side", "")), (SIDE, BASE)];
    let alias = "#[cfg(test)]\nuse base as backend;\n#[cfg(not(test))]\nuse side as backend;\n";
    let module = "#[cfg(test)]\nmod backend { pub use base::target; }\n#[cfg(not(test))]\nmod backend { pub use side::target; }\n";
    let called = "pub fn usage() {\n    target();\n}\n";
    // With the places that only one of the builds has, and those that both have.
    let cases = [
        (format!("{alias}pub fn usage() {{\n    backend::target();\n}}\n"), ["", ""], vec!["6:14"]),
        (format!("{module}pub fn usage() {{\n    backend::target();\n}}\n"), ["2:29", "4:29"], vec!["6:14"]),
        (format!("{alias}use backend::target;\n{called}"), ["", ""], vec!["5:14", "7:5"]),
        (format!("{alias}use backend::*;\n{called}"), ["", ""], vec!["7:5"]),
    ];
    let Some(mut ws) = workspace("ridx_names_path", (BASE, &cases[0].0, &uses), &more) else { return };
    for (above, [in_tests, without], shared) in cases {
        ws.write(ABOVE, &above);
        ws.index();
        let at = |places: &[&str], of: &str| {
            let there = places.iter().filter(|place| !place.is_empty()).map(|place| format!("{ABOVE}:{place}"));
            there.chain((!of.is_empty()).then(|| format!("{of}:1:8"))).collect::<Vec<_>>()
        };
        assert_eq!(ws.at("references", LIB, TARGET), at(&[in_tests], LIB), "{above}");
        assert_eq!(possible(&mut ws), at(&shared, ""), "{above}");
        assert_eq!(ws.callers(LIB, TARGET), Vec::<String>::new(), "{above}");
        assert_eq!(ws.at("references", SIDE, TARGET), at(&[&[without][..], &shared].concat(), SIDE), "{above}");
        assert_eq!(ws.callers(SIDE, TARGET), ["usage"], "{above}");
        for file in [LIB, SIDE] {
            let why = refusal(&mut ws, file, TARGET);
            assert!(why.contains("the tests"), "{why}");
        }
    }
}

/// A run that compiled all with the manifests of now knows the names, and Cargo is not asked for them.
#[test]
fn the_names_of_a_complete_run_are_known() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace("ridx_names_known", (BASE, "pub fn usage() {}\n", BOTH), &[]) else { return };
    let is_known = |ws: &Workspace| ridx_format::WorkspaceIndex::open(&ws.root).unwrap().has_names_of_now();
    assert!(!is_known(&ws), "`middle` did not compile");
    heal(&mut ws);
    assert!(is_known(&ws));
    let manifest = ws.texts["above/Cargo.toml"].clone();
    ws.write("above/Cargo.toml", &format!("{manifest}\n"));
    assert!(!is_known(&ws));
    ws.write("above/Cargo.toml", &manifest);
    assert!(is_known(&ws));
    ws.write("late/Cargo.toml", &package("late", ""));
    assert!(!is_known(&ws));
    // The first package in the folder of a pattern is beside none.
    ws.write("late/src/lib.rs", "pub fn late() {}\n");
    let root = ws.texts["Cargo.toml"].replace("[\"*\"]", "[\"above\", \"base\", \"late\", \"middle\", \"tools/*\"]");
    ws.write("Cargo.toml", &root);
    ws.write("tools/README.md", "No package yet.\n");
    ws.index();
    assert!(is_known(&ws));
    ws.write("tools/first/Cargo.toml", &package("first", ""));
    assert!(!is_known(&ws));
}
