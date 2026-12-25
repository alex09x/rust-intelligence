/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A file that was created after the last index has its types before the next one (issue #152).

use super::failed_build_tests::write;
use super::lsp_server::place;
use super::open_project::Project;
use super::*;
use crate::lsp::protocol::path_to_uri;
use serde_json::json;

macro_rules! text {
    ($name:literal) => {
        include_str!(concat!("open_files/", $name, ".txt"))
    };
}

/// What was indexed, and all that was written since then.
const BEFORE: [(&str, &str); 3] = [("lib.rs", "pub mod edited;\npub mod kept;\n"), ("edited.rs", text!("edited_before")), ("kept.rs", text!("kept"))];
const LIB: &str = "pub mod edited;\npub mod fresh;\npub mod kept;\npub mod one;\npub mod two;\npub mod uses_edited;\npub mod uses_fresh;\npub mod uses_refs;\n";
const NOW: [(&str, &str); 4] = [("edited.rs", text!("edited")), ("fresh.rs", text!("fresh")), ("one.rs", text!("one")), ("two.rs", text!("two"))];
const USES: [(&str, &str); 3] = [("uses_fresh.rs", text!("uses_fresh")), ("uses_edited.rs", text!("uses_edited")), ("uses_refs.rs", text!("uses_refs"))];

fn types_of_uses(project: &mut Project) -> Vec<Vec<String>> {
    USES.iter().map(|(file, text)| project.types(file, text)).collect()
}

#[test]
fn new_modules_have_the_types_that_the_compiler_finds_once_they_are_saved() {
    let _lock = lock_indexer_test();
    let project = || Project::new(&BEFORE);
    let Some(mut open) = project() else { return };
    let mut now = Vec::new();
    open.open("lib.rs", LIB);
    NOW.iter().chain(&USES).for_each(|(file, text)| drop(open.open(file, text)));
    now.push(("open", types_of_uses(&mut open)));

    let Some(mut without_line) = project() else { return };
    NOW.iter().chain(&USES).for_each(|(file, text)| drop(without_line.open(file, text)));
    now.push(("open, with no `mod` line", types_of_uses(&mut without_line)));

    let Some(mut on_disk) = project() else { return };
    write(&on_disk.src, "lib.rs", LIB);
    NOW.iter().chain(&USES).for_each(|(file, text)| write(&on_disk.src, file, text));
    now.push(("on disk", types_of_uses(&mut on_disk)));

    on_disk.index_again();
    let saved = types_of_uses(&mut on_disk);
    assert!(saved.iter().all(|types| types.len() > 5 && !types.iter().any(|ty| ty.ends_with('?'))), "{saved:#?}");
    for (how, types) in now {
        assert_eq!(types, saved, "{how}");
    }
}

const ROOT: &str = "pub struct Of<T>(pub T);\npub fn make() -> Of<u8> {\n    Of(1)\n}\n#[cfg(any())]\nmod left_out;\n";
const LEFT_OUT: &str = "pub struct Left(pub u8);\npub fn left(of: Left) {\n    let zero = of.0;\n    let of = crate::make();\n}\n";
const MAIN: &str = "pub struct Mine(pub char);\nfn main() {}\n";

fn package() -> Option<Project> {
    Project::new(&[("lib.rs", ROOT), ("left_out.rs", LEFT_OUT), ("main.rs", MAIN), ("../tests/old.rs", "#[test]\nfn old() {}\n")])
}

/// Saves `file` with `text`, as another program would.
fn write_and_tell(project: &mut Project, file: &str, text: &str) {
    let path = project.src.join(file);
    let kind = if path.exists() { 2 } else { 1 };
    write(&project.src, file, text);
    let changes = json!([{ "uri": path_to_uri(path.to_str().unwrap()), "type": kind }]);
    project.server.notify(json!({ "method": "workspace/didChangeWatchedFiles", "params": { "changes": changes } }));
}

/// Its text asks for `items`, each by a variable `asked…`.
fn asks(items: &[&str]) -> String {
    let lines: String = items.iter().enumerate().map(|(n, item)| format!("    let asked{n} = {item};\n")).collect();
    format!("pub struct Own(pub i8);\npub fn asks(own: Own) {{\n{lines}}}\n")
}

#[test]
fn a_new_module_belongs_to_the_crate_that_declares_it() {
    let _lock = lock_indexer_test();
    let Some(project) = package() else { return };
    ask_for_new_modules(project);
}

#[cfg(unix)]
#[test]
fn a_new_module_belongs_to_the_crate_that_the_index_knows_by_another_path() {
    let _lock = lock_indexer_test();
    let Some(project) = package() else { return };
    ask_for_new_modules(project.by_a_link());
}

fn ask_for_new_modules(mut project: Project) {
    let text = asks(&["own.0", "crate::make()", "crate::Mine('c').0"]);
    // By its folder it is one of the library.
    assert_eq!(project.types("made.rs", &text), ["asked0: i8", "asked1: Of<u8>", "asked2: ?"]);
    project.open("main.rs", &format!("mod made;\n{MAIN}"));
    assert_eq!(project.types("made.rs", &text), ["asked0: i8", "asked1: ?", "asked2: char"]);
    project.open("main.rs", MAIN);
    project.open("lib.rs", &format!("// mod other;\npub mod made;\n{ROOT}"));
    assert_eq!(project.types("made.rs", &text), ["asked0: i8", "asked1: Of<u8>", "asked2: ?"]);
    // Files that others of a new module are in are read from the disk.
    write_and_tell(&mut project, "made/deep.rs", "pub mod last;\npub struct Deep(pub i16);\n");
    write_and_tell(&mut project, "made/deep/last/mod.rs", "pub struct Last(pub super::Deep);\n");
    let deep = format!("pub mod deep;\n{}", asks(&["deep::Deep(1).0", "deep::last::Last(deep::Deep(1)).0", "super::make()"]));
    assert_eq!(project.types("made.rs", &deep), ["asked0: i16", "asked1: Deep", "asked2: Of<u8>"]);
    // The others see what is in it, and one that it is not in yet does not have its names.
    let lib = format!("pub mod made;\n{ROOT}pub fn uses() {{\n    let deep = made::deep::Deep(1).0;\n    let own = made::Own(1);\n}}\n");
    assert_eq!(project.types("lib.rs", &lib), ["deep: i16", "own: Own"]);
    // Closed without being saved it is no more.
    let uri = path_to_uri(project.src.join("made.rs").to_str().unwrap());
    project.server.notify(json!({ "method": "textDocument/didClose", "params": { "textDocument": { "uri": uri } } }));
    assert_eq!(project.types("lib.rs", &lib), ["deep: ?", "own: ?"]);
    write_and_tell(&mut project, "made.rs", &deep);
    assert_eq!(project.types("lib.rs", &lib), ["deep: i16", "own: Own"]);
    write_and_tell(&mut project, "made/deep.rs", "pub struct Deep(pub u16);\n");
    assert_eq!(project.types("lib.rs", &lib), ["deep: u16", "own: Own"]);
    let test = asks(&["app::make()", "own.0"]);
    // Another target, beside the test that is known or the first in its folder: a crate that uses the library.
    for file in ["../tests/new.rs", "../examples/first.rs", "../benches/first/main.rs", "bin/first.rs"] {
        assert_eq!(project.types(file, &format!("use app::Of;\n{test}")), ["asked0: Of<u8>", "asked1: i8"], "{file}");
    }
}

#[test]
fn a_new_module_is_found_by_the_line_that_is_compiled() {
    let _lock = lock_indexer_test();
    let Some(mut project) = package() else { return };
    // Inside a module that is written in the text.
    project.open("lib.rs", &format!("{ROOT}#[cfg(test)]\nmod checks {{\n    mod made;\n    pub struct Check(pub f64);\n}}\n"));
    assert_eq!(project.types("checks/made.rs", &asks(&["super::Check(1.0).0", "crate::make()"])), ["asked0: f64", "asked1: Of<u8>"]);
    // The library leaves it out, and the program does not.
    project.open("lib.rs", &format!("#[cfg(any())]\nmod made;\n{ROOT}"));
    let text = asks(&["crate::Mine('c').0"]);
    assert_eq!(project.types("made.rs", &text), ["asked0: ?"]);
    project.open("main.rs", &format!("mod made;\n{MAIN}"));
    assert_eq!(project.types("made.rs", &text), ["asked0: char"]);
}

/// What hover shows for the variable `name` in `file`, which is not open.
fn hover_on_disk(project: &mut Project, file: &str, name: &str) -> String {
    let path = project.src.join(file);
    let (line, character) = place(&fs::read_to_string(&path).unwrap(), &format!("let |{name} ="));
    let at = json!({ "textDocument": { "uri": path_to_uri(path.to_str().unwrap()) }, "position": { "line": line, "character": character } });
    let hover = project.server.send(json!({ "method": "textDocument/hover", "params": at }));
    hover["result"]["contents"]["value"].as_str().unwrap_or_default().lines().find(|line| line.starts_with("let ")).unwrap_or_default().to_string()
}

#[test]
fn a_new_file_is_what_it_is_on_disk() {
    let _lock = lock_indexer_test();
    let Some(mut project) = package() else { return };
    let lib = format!("pub mod made;\n{ROOT}pub fn uses() {{\n    let own = made::Own(1).0;\n}}\n");
    write_and_tell(&mut project, "made.rs", &asks(&["1u16"]));
    assert_eq!(hover_on_disk(&mut project, "made.rs", "asked0"), "let asked0: u16");
    // Nobody tells of the next text.
    write(&project.src, "made.rs", &asks(&["1u32", "own.0"]));
    assert_eq!((hover_on_disk(&mut project, "made.rs", "asked0"), hover_on_disk(&mut project, "made.rs", "asked1")), ("let asked0: u32".into(), "let asked1: i8".into()));
    assert_eq!(project.types("lib.rs", &lib), ["own: i8"]);
    fs::remove_file(project.src.join("made.rs")).unwrap();
    let uri = path_to_uri(project.src.join("made.rs").to_str().unwrap());
    project.server.notify(json!({ "method": "workspace/didChangeWatchedFiles", "params": { "changes": [{ "uri": uri, "type": 3 }] } }));
    assert_eq!(project.types("lib.rs", &lib), ["own: ?"]);
    write_and_tell(&mut project, "made.rs", "pub struct Own(pub u64);\n");
    assert_eq!(project.types("lib.rs", &lib), ["own: u64"]);
    // Asked about after nobody told that it is gone.
    write_and_tell(&mut project, "made.rs", &asks(&["1u16"]));
    let path = project.src.join("made.rs");
    let at = json!({ "textDocument": { "uri": path_to_uri(path.to_str().unwrap()) }, "position": { "line": 2, "character": 8 } });
    let mut hover = || project.server.send(json!({ "method": "textDocument/hover", "params": at }))["result"].clone();
    assert!(hover().is_object());
    fs::remove_file(&path).unwrap();
    assert!(hover().is_null());
}

#[test]
fn a_new_file_is_answered_about_like_the_others() {
    let _lock = lock_indexer_test();
    let Some(mut project) = package() else { return };
    let text = "use crate::Of;\npub fn asks(of: Of<u8>) {\n    let got = of.0;\n    let made = crate::make();\n    made.;\n}\n";
    let files = [("lib.rs", ROOT)];
    assert_eq!(project.definition("made.rs", text, "crate::|make()", &files).as_deref(), Some("lib.rs: pub fn make() -> Of<u8> {"));
    assert_eq!(project.definition("made.rs", text, "use crate::|Of", &files).as_deref(), Some("lib.rs: pub struct Of<T>(pub T);"));
    assert_eq!(project.hover("made.rs", text, "made"), "let made: Of<u8>");
    assert_eq!(project.members("made.rs", text, "made.|;").first().map(String::as_str), Some("0"));
    assert_eq!(project.signature("made.rs", "pub fn asks() {\n    crate::Of(1);\n}\n", "Of(|1)"), "struct Of(T)");
}

#[test]
fn a_file_that_is_left_out_is_no_new_module() {
    let _lock = lock_indexer_test();
    let Some(mut project) = package() else { return };
    let uses = format!("{ROOT}pub fn uses() {{\n    let made = make();\n    let left = left_out::Left(1).0;\n}}\n");
    let before = project.types("lib.rs", &uses);
    assert_eq!(before, ["made: Of<u8>", "left: ?"]);
    project.open("left_out.rs", LEFT_OUT);
    assert_eq!(project.types("lib.rs", &uses), before);
    // Until its line is compiled.
    let shown = uses.replace("#[cfg(any())]\n", "");
    assert_eq!(project.types("lib.rs", &shown), ["made: Of<u8>", "left: u8"]);
    assert_eq!(project.types("left_out.rs", LEFT_OUT), ["zero: u8", "of: Of<u8>"]);
}

/// A folder that is left out. The crate has another `Same` in its root.
const SAME: &str = "pub struct Same(pub u8);\nimpl Same {\n    pub fn of_root() {}\n}\n#[cfg(any())]\nmod left;\nmod by_itself;\n";
/// A module in one that leaves itself out.
const BELOW: &str = "pub fn asks() {\n}\n";
const BY_ITSELF: &str = "#![cfg(any())]\npub struct Same;\nimpl Same {\n    pub fn of_file() {}\n}\npub fn asks() {\n}\n";
const LEFT: &str = "pub mod deep;
pub struct Same {
    pub own: u16,
}
impl Same {
    pub fn new() -> Same {
        Same { own: 1 }
    }
}
pub fn asks(same: Same) {
    Same::new();
}
";
const DEEP: &str = "pub struct Deep {\n    pub below: i64,\n}\npub fn asks() {\n    super::Same::new();\n}\n";

/// The labels of what is offered where `typed` is put in at the end of the last function of `text`.
fn offered(project: &mut Project, file: &str, text: &str, typed: &str) -> Vec<String> {
    let text = format!("{}    {typed};\n}}\n", text.strip_suffix("}\n").unwrap());
    let (uri, (line, character)) = (project.open(file, &text), place(&text, &format!("{typed}|;\n}}\n")));
    project.server.completion(&uri, line, character).iter().map(|item| item["label"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_file_that_is_left_out_is_a_module_of_its_own_for_the_questions_about_it() {
    let _lock = lock_indexer_test();
    let Some(mut project) =
        Project::new(&[("lib.rs", SAME), ("left.rs", LEFT), ("left/deep.rs", DEEP), ("by_itself.rs", BY_ITSELF), ("by_itself/below.rs", BELOW), ("../tests/root.rs", BY_ITSELF)])
    else {
        return;
    };
    // Also with a changed text.
    for (left, deep) in [(LEFT.to_string(), DEEP.to_string()), (format!("struct More;\n{LEFT}"), format!("struct More;\n{DEEP}"))] {
        for (file, text, same) in [("left.rs", &left, "|Same::new();"), ("left/deep.rs", &deep, "super::|Same::new();")] {
            let declared = project.definition(file, text, same, &[("left.rs", &left)]);
            assert_eq!(declared.as_deref(), Some("left.rs: pub struct Same {"), "{file}");
            let declared = project.definition(file, text, "Same::|new();", &[("left.rs", &left)]);
            assert_eq!(declared.as_deref(), Some("left.rs: pub fn new() -> Same {"), "{file}");
        }
        for (file, text, typed, first) in [
            ("left.rs", &left, "Same::", "new"),
            ("left.rs", &left, "crate::Same::", "of_root"),
            ("left.rs", &left, "crate::left::deep::Deep::", "into(as Into)"),
            ("left.rs", &left, "same.", "own"),
            ("left.rs", &left, "Same::new().", "own"),
            ("left.rs", &left, "crate::Same(1).", "0"),
            ("left/deep.rs", &deep, "super::Same::", "new"),
            ("left/deep.rs", &deep, "super::Same::new().", "own"),
            ("left/deep.rs", &deep, "crate::Same::", "of_root"),
            ("by_itself.rs", &BY_ITSELF.to_string(), "Same::", "of_file"),
            ("by_itself.rs", &BY_ITSELF.to_string(), "super::Same::", "of_root"),
            ("by_itself/below.rs", &BELOW.to_string(), "super::Same::", "of_file"),
            ("by_itself/below.rs", &BELOW.to_string(), "crate::Same::", "of_root"),
        ] {
            assert_eq!(offered(&mut project, file, text, typed)[0], first, "{typed} in {file}");
        }
        let of_module = offered(&mut project, "left.rs", &left, "crate::left::");
        assert!(["asks", "deep", "Same"].iter().all(|name| of_module.iter().any(|label| label == name)), "{of_module:?}");
    }
    // The crate does not have it, nor a new one of that kind.
    let fresh = BY_ITSELF.replace("of_file", "of_fresh");
    let uses = format!("mod fresh;\n{SAME}fn asks() {{\n    let left = left::Same::new();\n}}\n");
    for _ in 0..2 {
        assert_eq!(offered(&mut project, "fresh.rs", &fresh, "Same::")[0], "of_fresh");
        assert_eq!(project.types("lib.rs", &uses), ["left: ?"]);
        let of_crate = offered(&mut project, "lib.rs", &uses, "crate::");
        assert!(!of_crate.iter().any(|label| ["left", "by_itself", "fresh"].contains(&label.as_str())), "{of_crate:?}");
    }
    // Without the line that leaves it out it is a module like the others. So is the root of a crate.
    let kept = BY_ITSELF.replace("#![cfg(any())]\n", "");
    for text in [&kept, BY_ITSELF, &kept] {
        for (file, typed) in [("by_itself.rs", "Same::"), ("../tests/root.rs", "Same::"), ("../tests/root.rs", "crate::Same::")] {
            assert_eq!(offered(&mut project, file, text, typed)[0], "of_file", "{typed} in {file}");
        }
    }
    project.open("by_itself.rs", &kept);
    assert_eq!(
        offered(&mut project, "lib.rs", SAME.replace("#[cfg(any())]\nmod left;\nmod by_itself;\n", "mod by_itself;\nfn asks() {\n}\n").as_str(), "by_itself::Same::")[0],
        "of_file"
    );
}

/// The library and the program of a package can have one name, and so do the units with the tests of each.
#[cfg(unix)]
#[test]
fn code_of_the_tests_is_in_the_unit_of_its_file() {
    let _lock = lock_indexer_test();
    let Some(project) = package() else { return };
    let mut project = project.by_a_link();
    for (file, text, own, ty) in [("lib.rs", ROOT, "make()", "own: Of<u8>"), ("main.rs", MAIN, "Mine('c')", "own: Mine")] {
        let text = format!("{text}#[cfg(test)]\nfn in_tests() {{\n    let own = crate::{own};\n}}\n");
        assert_eq!(project.types(file, &text), [ty], "{file}");
    }
}

#[test]
fn a_new_module_of_the_tests_is_none_of_the_library() {
    let _lock = lock_indexer_test();
    let Some(mut project) = package() else { return };
    let checks = "impl crate::Of<u8> {\n    pub fn checked(&self) -> u64 {\n        1\n    }\n}\n#[test]\nfn check() {\n    let known = crate::make().checked();\n    let shown = crate::uses();\n}\n";
    let lib = format!(
        "#[cfg(test)]\nmod checks;\n{ROOT}pub fn uses() {{\n    let hidden = make().checked();\n}}\n#[cfg(test)]\nfn in_tests() {{\n    let seen = make().checked();\n}}\n"
    );
    project.open("lib.rs", &lib);
    assert_eq!(project.types("checks.rs", checks), ["known: u64", "shown: ()"]);
    assert_eq!(project.types("lib.rs", &lib), ["hidden: ?", "seen: u64"]);
}
