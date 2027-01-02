/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Only what the texts tell for certain is in an answer about crates without an index. The rest is told beside it, and nothing is left out without a word.

use super::asked_workspace::{package, Workspace};
use super::*;
use serde_json::json;
use std::collections::BTreeMap;

pub(super) const LIB: &str = "base/src/lib.rs";
pub(super) const ABOVE: &str = "above/src/lib.rs";
const BROKEN: &str = "pub fn middle() -> u8 {\n    \"text\"\n}\n";
pub(super) const BASE: &str = "pub fn target() {}\npub trait Port {}\n";
pub(super) const BOTH: &str = "[dependencies]\nbase = { path = \"../base\" }\nmiddle = { path = \"../middle\" }\n";

/// `above` uses `base`, and `middle`, which does not compile. `rest`: of its `Cargo.toml`. `more` are other files, or others in place of these.
pub(super) fn workspace(name: &str, (base, above, rest): (&str, &str, &str), more: &[(&str, &str)]) -> Option<Workspace> {
    let root = "[workspace]\nresolver = \"2\"\nmembers = [\"*\"]\nexclude = [\"target\", \"other\"]\n";
    let mut texts = BTreeMap::from([("Cargo.toml".to_string(), root.to_string())]);
    for (folder, rest, text) in [("base", "", base), ("middle", "", BROKEN), ("above", rest, above)] {
        texts.insert(format!("{folder}/Cargo.toml"), package(folder, rest));
        texts.insert(format!("{folder}/src/lib.rs"), text.to_string());
    }
    texts.extend(more.iter().map(|(file, text)| (file.to_string(), text.to_string())));
    Workspace::new(name, texts)
}

/// The places that the last answer left out.
pub(super) fn possible(ws: &mut Workspace) -> Vec<String> {
    let places = ws.server.possible_places();
    ws.places(&places["places"])
}

/// The file of the root can be gone for a moment, as while a tool writes it anew.
#[test]
fn a_crate_whose_root_is_gone_has_no_places() {
    let _lock = lock_indexer_test();
    let other = [("second/Cargo.toml", &*package("second", BOTH)), ("second/src/lib.rs", "pub fn second() {\n    base::target();\n    above::usage();\n}\n")];
    let Some(mut ws) = workspace("ridx_certain_root", (BASE, "pub fn usage() {\n    base::target();\n}\n", BOTH), &other) else { return };
    let both = ["above/src/lib.rs:2:11", "second/src/lib.rs:2:11"];
    assert_eq!(ws.at("references", LIB, "pub fn |target")[..1], both[..1]);
    let (here, away) = (ws.root.join(ABOVE), ws.root.join("above/src/lib.gone"));
    std::fs::rename(&here, &away).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(ws.at("references", LIB, "pub fn |target"), ["base/src/lib.rs:1:8", both[1]]);
    assert_eq!(ws.callers(LIB, "pub fn |target"), ["second"]);
    assert_eq!(ws.at("implementation", LIB, "pub trait |Port"), Vec::<String>::new());
    assert_eq!(ws.at("definition", "second/src/lib.rs", "above::|usage"), Vec::<String>::new());
    std::fs::rename(&away, &here).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(ws.callers(LIB, "pub fn |target"), ["second", "usage"]);
}

/// Another package can have the name of a member.
#[test]
fn a_package_is_known_by_its_path() {
    let _lock = lock_indexer_test();
    let other = package("base", "[workspace]\n").replace("0.1.0", "0.2.0");
    let more = [("other/Cargo.toml", &*other), ("other/src/lib.rs", "pub fn target() {}\n")];
    for (number, name) in ["base", "renamed"].into_iter().enumerate() {
        let rest = format!("[dependencies]\nmiddle = {{ path = \"../middle\" }}\n{name} = {{ path = \"../other\", package = \"base\" }}\n");
        let above = format!("pub fn usage() {{\n    {name}::target();\n}}\n");
        let Some(mut ws) = workspace(&format!("ridx_certain_path{number}"), (BASE, &above, &rest), &more) else { return };
        assert_eq!(ws.at("references", LIB, "pub fn |target"), ["base/src/lib.rs:1:8"], "{name}");
        assert_eq!(ws.callers(LIB, "pub fn |target"), Vec::<String>::new(), "{name}");
        // An editor asks in a file that is open.
        ws.server.open_with(&ws.root.join(ABOVE), &above);
        assert_eq!(ws.at("definition", ABOVE, "::|target"), ["other/src/lib.rs:1:8"], "{name}");
        assert_eq!(possible(&mut ws), Vec::<String>::new(), "{name}");
    }
}

/// Which of two imports holds is up to the configuration, also when nothing is known of one.
#[test]
fn a_name_that_another_import_can_give_is_not_certain() {
    let _lock = lock_indexer_test();
    let base = "pub fn exit(_: i32) {}\npub fn sure() {}\npub fn alike() {}\n";
    let above = "#[cfg(unix)]
use std::process::exit;
#[cfg(not(unix))]
use base::exit;
use base::sure;
pub fn usage() {
    exit(0);
    sure();
}
pub fn inside() {
    use std::process::exit;
    exit(1);
}
pub mod alike {
    pub use base::alike;
}
pub use alike::alike;
pub fn named_alike() {
    alike();
}
pub mod by_glob {
    #[cfg(unix)]
    use std::process::*;
    #[cfg(not(unix))]
    use base::*;
    pub fn of_glob() {
        exit(2);
    }
}
";
    let Some(mut ws) = workspace("ridx_certain_import", (base, above, BOTH), &[]) else { return };
    assert_eq!(ws.at("references", LIB, "pub fn |exit"), ["above/src/lib.rs:4:11", "base/src/lib.rs:1:8"]);
    assert_eq!(possible(&mut ws), ["above/src/lib.rs:27:9", "above/src/lib.rs:7:5"]);
    assert_eq!(ws.callers(LIB, "pub fn |exit"), Vec::<String>::new());
    assert_eq!(ws.at("definition", ABOVE, "    |exit(0)"), Vec::<String>::new());
    assert_eq!(ws.callers(LIB, "pub fn |sure"), ["usage"]);
    assert_eq!(ws.callers(LIB, "pub fn |alike"), ["named_alike"]);
    assert_eq!(possible(&mut ws), Vec::<String>::new());
}

/// The crate with the item can hand it on under another name.
#[test]
fn uses_by_another_name_of_the_library_are_found() {
    let _lock = lock_indexer_test();
    let base = format!("{BASE}pub use target as alt;\npub use Port as Contract;\npub mod deep {{\n    pub use super::alt as deeper;\n}}\n");
    let above = "pub fn usage() {
    base::alt();
}
pub fn other() {
    base::deep::deeper();
}
pub struct Mine;
impl base::Contract for Mine {}
";
    let Some(mut ws) = workspace("ridx_certain_alias", (&base, above, BOTH), &[]) else { return };
    let of_above = |places: Vec<String>| places.into_iter().filter(|place| place.starts_with("above")).collect::<Vec<_>>();
    assert_eq!(of_above(ws.at("references", LIB, "pub fn |target")), ["above/src/lib.rs:2:11", "above/src/lib.rs:5:17"]);
    assert_eq!(ws.callers(LIB, "pub fn |target"), ["other", "usage"]);
    assert_eq!(ws.at("implementation", LIB, "pub trait |Port"), ["above/src/lib.rs:8:25"]);
    // One that is not saved yet.
    let now = base.replace("target as alt", "target as fresh").replace("super::alt", "super::fresh").replace("Port as Contract", "Port as Treaty");
    ws.server.open_with(&ws.root.join(LIB), &now);
    ws.server.open_with(&ws.root.join(ABOVE), &above.replace("alt", "fresh").replace("Contract", "Treaty"));
    assert_eq!(of_above(ws.at("references", LIB, "pub fn |target")), ["above/src/lib.rs:2:11", "above/src/lib.rs:5:17"]);
    assert_eq!(ws.at("implementation", LIB, "pub trait |Port"), ["above/src/lib.rs:8:23"]);
}

pub(super) const FOR_TESTS: &str = "[dependencies]\nbase = { path = \"../base\" }\n[dev-dependencies]\nmiddle = { path = \"../middle\" }\n";

/// The library has an index, and its tests have none. What is for the tests can be told by a line in another file.
#[test]
fn a_file_of_the_tests_is_new_as_a_whole() {
    let _lock = lock_indexer_test();
    let tests = "pub fn helper() {\n    base::target();\n}\npub struct Mine;\nimpl base::Port for Mine {}\nmod more;\n";
    let more = [("above/src/tests/mod.rs", tests), ("above/src/tests/more.rs", "fn deeper() {\n    base::target();\n}\n")];
    let Some(mut ws) = workspace("ridx_certain_tests", (BASE, "#[cfg(test)]\nmod tests;\n", FOR_TESTS), &more) else { return };
    assert_eq!(ws.at("references", LIB, "pub fn |target"), ["above/src/tests/mod.rs:2:11", "above/src/tests/more.rs:2:11", "base/src/lib.rs:1:8"]);
    assert_eq!(ws.callers(LIB, "pub fn |target"), ["deeper", "helper"]);
    assert_eq!(ws.at("implementation", LIB, "pub trait |Port"), ["above/src/tests/mod.rs:5:21"]);
    assert_eq!(ws.at("definition", "above/src/tests/mod.rs", "base::|target"), ["base/src/lib.rs:1:8"]);
}

/// Code of the library and of its tests can be on one line.
#[test]
fn a_line_with_tests_and_other_code() {
    let _lock = lock_indexer_test();
    let above = "pub fn usage() { base::target(); } #[cfg(test)] mod tests { #[test] fn in_tests() { base::target(); } }\npub fn plain() { base::target(); }\n";
    let Some(mut ws) = workspace("ridx_certain_line", (BASE, above, FOR_TESTS), &[]) else { return };
    assert_eq!(ws.at("references", LIB, "pub fn |target"), ["above/src/lib.rs:1:24", "above/src/lib.rs:1:91", "above/src/lib.rs:2:24", "base/src/lib.rs:1:8"]);
    assert_eq!(ws.callers(LIB, "pub fn |target"), ["in_tests", "plain", "usage"]);
}

/// The names that only the code around them has.
#[test]
fn local_names_have_their_uses() {
    let _lock = lock_indexer_test();
    let above = "pub fn usage<T: Copy, 'a>(given: &'a T) -> &'a T {
    let size = 1;
    let twice = |one: u8| one + size;
    'out: loop {
        println!(\"{size} {}\", twice(2));
        break 'out;
    }
    given
}
";
    let Some(mut ws) = workspace("ridx_certain_local", (BASE, above, BOTH), &[]) else { return };
    let cases = [
        ("let |size", ["2:9", "3:33", "5:20"].as_slice()),
        ("let |twice", &["3:9", "5:31"]),
        ("|one: u8", &["3:18", "3:27"]),
        ("(|given", &["1:27", "8:5"]),
        ("<|T: Copy", &["1:14", "1:38", "1:48"]),
        ("|'a>(", &["1:23", "1:35", "1:45"]),
        ("|'out: loop", &["4:5", "6:15"]),
    ];
    for is_open in [false, true] {
        if is_open {
            ws.server.open(&ws.root.join(ABOVE));
        }
        for (mark, uses) in &cases {
            let uses: Vec<String> = uses.iter().map(|at| format!("{ABOVE}:{at}")).collect();
            assert_eq!(ws.at("references", ABOVE, mark), uses, "{mark}");
        }
    }
}

/// A file can be in a crate with an index and in one without.
#[test]
fn a_shared_file_keeps_the_uses_that_the_index_has() {
    let _lock = lock_indexer_test();
    let module = "#[path = \"../../shared.rs\"]\npub mod shared;\n";
    let sound = format!("{module}pub fn apart() -> Option<u8> {{\n    None.or_else(|| Some(2))\n}}\n");
    let shared = "pub struct Own {\n    pub size: u8,\n}\npub fn shared(own: Own) -> Option<u8> {\n    base::target();\n    Some(own.size).or_else(|| None)\n}\n";
    let more = [("sound/Cargo.toml", &*package("sound", "[dependencies]\nbase = { path = \"../base\" }\n")), ("sound/src/lib.rs", &sound), ("shared.rs", shared)];
    let Some(mut ws) = workspace("ridx_certain_shared", (BASE, module, BOTH), &more) else { return };
    assert_eq!(ws.at("references", "shared.rs", "pub |size"), ["shared.rs:2:9", "shared.rs:6:14"]);
    assert_eq!(ws.at("references", LIB, "pub fn |target"), ["base/src/lib.rs:1:8", "shared.rs:5:11"]);
    // The declaration is in no folder of the workspace.
    for (file, mark) in [("sound/src/lib.rs", "None.|or_else"), ("shared.rs", ").|or_else")] {
        let found = ws.ask("references", file, mark);
        let has = |end: &str| found.as_array().into_iter().flatten().any(|one| one["uri"].as_str().is_some_and(|uri| uri.ends_with(end)));
        assert!(has("/shared.rs") && has("/sound/src/lib.rs"), "{file}: {found}");
    }
}

#[test]
fn a_variant_is_a_symbol_of_the_workspace() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace("ridx_certain_variant", (BASE, "pub enum Fruit {\n    Nectarine,\n    Apple,\n}\n", BOTH), &[]) else { return };
    assert_eq!(ws.symbols("Fruit"), ["above/src/lib.rs:1:10"]);
    assert_eq!(ws.symbols("Nectarine"), ["above/src/lib.rs:2:5"]);
}

/// A macro can leave out what it is given. Those of the standard library do not.
#[test]
fn what_a_macro_is_given_is_not_certain() {
    let _lock = lock_indexer_test();
    let above = "macro_rules! ignore {
    ($e:expr) => {};
}
pub fn usage() {
    ignore!(base::target());
}
pub fn known() {
    assert_eq!(base::target(), ());
}
pub fn words() {
    stringify!(base::target());
}
";
    let Some(mut ws) = workspace("ridx_certain_macro", (BASE, above, BOTH), &[]) else { return };
    assert_eq!(ws.at("references", LIB, "pub fn |target"), ["above/src/lib.rs:8:22", "base/src/lib.rs:1:8"]);
    assert_eq!(possible(&mut ws), ["above/src/lib.rs:5:19"]);
    assert_eq!(ws.callers(LIB, "pub fn |target"), ["known"]);
    // One of the crate can have such a name too.
    ws.server.open_with(&ws.root.join(ABOVE), &above.replace("ignore", "assert_eq").replace("($e:expr)", "($($e:expr),*)"));
    assert_eq!(ws.at("references", LIB, "pub fn |target"), ["base/src/lib.rs:1:8"]);
    assert_eq!(possible(&mut ws), ["above/src/lib.rs:5:22", "above/src/lib.rs:8:22"]);
}

/// A new package is in no index and in no list of what the index lacks.
#[test]
fn a_rename_tells_what_it_leaves_in_a_new_package() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace("ridx_certain_rename", (BASE, "pub fn usage() {}\n", BOTH), &[]) else { return };
    ws.write("middle/src/lib.rs", "pub fn middle() {}\n");
    ws.index();
    ws.write("late/src/lib.rs", "pub fn late() {\n    base::target();\n}\n");
    ws.write("late/Cargo.toml", &package("late", "[dependencies]\nbase = { path = \"../base\" }\n"));
    let params = json!({ "textDocument": { "uri": ws.uri(LIB) }, "position": { "line": 0, "character": 7 }, "newName": "goal" });
    ws.server.shown.clear();
    let answer = ws.server.send(json!({ "method": "textDocument/rename", "params": params }));
    assert!(!answer["error"].is_object(), "{answer}");
    let expected = "Some places were not renamed. No run has indexed the code yet, and `target` may be the same there: late/src/lib.rs:2.";
    assert_eq!(ws.server.shown, [expected], "{answer}");
}

/// Which `impl`s a macro makes no text tells, but that it gets the trait, or has an `impl` of it in its own code.
#[test]
fn an_implementation_that_a_macro_makes_is_possible() {
    let _lock = lock_indexer_test();
    let cases = [
        ("macro_rules! implement {\n    ($ty:ty, $tr:path) => { impl $tr for $ty {} };\n}\npub struct Mine;\nimplement!(Mine, base::Port);\n", vec!["above/src/lib.rs:5:24"]),
        ("macro_rules! implement {\n    ($ty:ty) => { impl base::Port for $ty {} };\n}\npub struct Mine;\nimplement!(Mine);\n", vec!["above/src/lib.rs:2:30"]),
        ("macro_rules! take {\n    ($ty:ty) => { fn take(_: &dyn base::Port) {} };\n}\ntake!(u8);\npub fn usage() {\n    vec![0 as *const dyn base::Port];\n}\n", vec![]),
    ];
    let Some(mut ws) = workspace("ridx_certain_made_impls", (BASE, cases[0].0, BOTH), &[]) else { return };
    for (above, expected) in cases {
        ws.write(ABOVE, above);
        ws.index();
        assert_eq!(ws.at("implementation", LIB, "pub trait |Port"), Vec::<String>::new(), "{above}");
        assert_eq!(possible(&mut ws), expected, "{above}");
    }
}
