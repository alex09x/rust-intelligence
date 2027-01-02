/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Questions about code that is newer than its index: a crate below it stopped compiling, so that it keeps the last index, or no run has
//! come to it yet. `above` needs `base` and `middle`, and `sound` needs `base` alone.

use super::asked_workspace::{package, Workspace};
use super::certain_names_tests::{refusal, rename};
use super::lock_indexer_test;
use serde_json::json;
use std::collections::BTreeMap;

const BASE: &str = "pub trait Port {\n    fn go(&self);\n}\n\npub fn target() {}\n";
const MIDDLE: &str = "pub fn middle() -> u8 {\n    1\n}\n";
const BROKEN: &str = "pub fn middle() -> u8 {\n    \"text\"\n}\n";
const SIDE: &str = "pub fn side() {}\npub trait Extra {}\npub struct Given {\n    pub size: u8,\n}\n";
const ABOVE: &str = "pub struct Above;

impl base::Port for Above {
    fn go(&self) {}
}

pub fn in_above() {
    base::target();
    middle::middle();
}
";
/// With the new dependency `side`. The module `other` has a `side` of its own.
const ABOVE_NOW: &str = "pub struct Above;

impl base::Port for Above {
    fn go(&self) {}
}
use side::Extra;
pub fn in_above() {
    base::target();
    middle::middle();
}
pub fn fresh() {
    side::side();
}
impl Extra for Above {}
mod other {
    fn side() {}
    fn own() {
        side();
        self::side();
    }
}
";

fn needs(names: &[&str]) -> String {
    "[dependencies]\n".to_string() + &names.iter().map(|name| format!("{name} = {{ path = \"../{name}\" }}\n")).collect::<String>()
}

fn workspace(middle: &str) -> Option<Workspace> {
    let sound = ABOVE.replace("Above", "Sound").replace("in_above", "in_sound").replace("    middle::middle();\n", "");
    let crates = [("base", BASE, vec![]), ("middle", middle, vec![]), ("side", SIDE, vec![]), ("sound", &sound, vec!["base"]), ("above", ABOVE, vec!["base", "middle"])];
    let mut texts = BTreeMap::from([("Cargo.toml".to_string(), "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n".to_string())]);
    for (name, text, uses) in crates {
        texts.insert(format!("crates/{name}/Cargo.toml"), package(name, &needs(&uses)));
        texts.insert(format!("crates/{name}/src/lib.rs"), text.to_string());
    }
    Workspace::new("ridx_newer_code", texts)
}

const BASE_FILE: &str = "crates/base/src/lib.rs";
const SIDE_FILE: &str = "crates/side/src/lib.rs";
const ABOVE_FILE: &str = "crates/above/src/lib.rs";

/// Writes the texts of now for `above`.
fn change(ws: &mut Workspace) {
    ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
    ws.write(ABOVE_FILE, ABOVE_NOW);
}

/// What the answers about `side` have, by the texts of now.
fn check_side(ws: &mut Workspace, when: &str) {
    assert_eq!(ws.at("references", SIDE_FILE, "fn |side"), ["crates/above/src/lib.rs:12:11", "crates/side/src/lib.rs:1:8"], "{when}");
    assert_eq!(ws.at("references", SIDE_FILE, "trait |Extra"), ["crates/above/src/lib.rs:14:6", "crates/above/src/lib.rs:6:11", "crates/side/src/lib.rs:2:11"], "{when}");
    assert_eq!(ws.at("implementation", SIDE_FILE, "trait |Extra"), ["crates/above/src/lib.rs:14:16"], "{when}");
    assert_eq!(ws.callers(SIDE_FILE, "fn |side"), ["fresh"], "{when}");
    assert_eq!(ws.symbols("fresh"), ["crates/above/src/lib.rs:11:8"], "{when}");
    assert_eq!(ws.at("references", BASE_FILE, "fn |target"), ["crates/above/src/lib.rs:8:11", "crates/base/src/lib.rs:5:8", "crates/sound/src/lib.rs:8:11"], "{when}");
}

#[test]
fn the_first_index_is_made_while_a_crate_does_not_compile() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(BROKEN) else { return };
    assert_eq!(ws.at("references", BASE_FILE, "fn |target"), ["crates/above/src/lib.rs:8:11", "crates/base/src/lib.rs:5:8", "crates/sound/src/lib.rs:8:11"]);
    assert_eq!(ws.at("implementation", BASE_FILE, "trait |Port"), ["crates/above/src/lib.rs:3:21", "crates/sound/src/lib.rs:3:21"]);
    assert_eq!(ws.callers(BASE_FILE, "fn |target"), ["in_above", "in_sound"]);
    assert_eq!(ws.symbols("in_above"), ["crates/above/src/lib.rs:7:8"]);
}

#[test]
fn a_new_dependency_of_a_crate_that_keeps_its_last_index() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    ws.write("crates/middle/src/lib.rs", BROKEN);
    change(&mut ws);
    check_side(&mut ws, "before the next run");
    ws.index();
    check_side(&mut ws, "after it");
    ws.server.open(&ws.root.join(ABOVE_FILE));
    check_side(&mut ws, "open");
    ws.write("crates/middle/src/lib.rs", MIDDLE);
    ws.index();
    check_side(&mut ws, "mended");
}

#[test]
fn questions_in_code_that_is_newer_than_its_index() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    ws.write("crates/middle/src/lib.rs", BROKEN);
    change(&mut ws);
    ws.index();
    ws.server.open(&ws.root.join(ABOVE_FILE));
    assert_eq!(ws.at("definition", ABOVE_FILE, "side::|side();"), ["crates/side/src/lib.rs:1:8"]);
    assert_eq!(ws.at("definition", ABOVE_FILE, "self::|side();"), ["crates/above/src/lib.rs:16:8"]);
    assert_eq!(ws.at("references", ABOVE_FILE, "side::|side();"), ["crates/above/src/lib.rs:12:11", "crates/side/src/lib.rs:1:8"]);
    assert_eq!(ws.at("definition", ABOVE_FILE, "base::|target"), ["crates/base/src/lib.rs:5:8"]);
    let shown = ws.ask("hover", ABOVE_FILE, "side::|side();");
    assert!(shown["contents"]["value"].as_str().is_some_and(|text| text.contains("pub fn side()")), "{shown}");
}

/// A text that nobody saved, and a module that is new.
#[test]
fn a_new_module_uses_the_new_dependency() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    ws.write("crates/middle/src/lib.rs", BROKEN);
    ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
    ws.write("crates/above/src/module.rs", "use side::side;\npub fn inside() {\n    side();\n}\n");
    let uri = ws.server.open_with(&ws.root.join(ABOVE_FILE), &format!("{ABOVE}mod module;\n"));
    let expected = ["crates/above/src/module.rs:1:11", "crates/above/src/module.rs:3:5", "crates/side/src/lib.rs:1:8"];
    assert_eq!(ws.at("references", SIDE_FILE, "fn |side"), expected);
    ws.server.notify(json!({ "method": "textDocument/didClose", "params": { "textDocument": { "uri": uri } } }));
    ws.write(ABOVE_FILE, &format!("{ABOVE}mod module;\n"));
    ws.index();
    assert_eq!(ws.at("references", SIDE_FILE, "fn |side"), expected);
}

/// It is in neither the index nor the list of what that lacks, until a run comes to it.
#[test]
fn a_new_crate_is_known_before_the_next_run() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    let without = ["crates/above/src/lib.rs:8:11", "crates/base/src/lib.rs:5:8", "crates/sound/src/lib.rs:8:11"];
    let with = ["crates/above/src/lib.rs:8:11", "crates/base/src/lib.rs:5:8", "crates/late/src/lib.rs:2:11", "crates/sound/src/lib.rs:8:11"];
    assert_eq!(ws.at("references", BASE_FILE, "fn |target"), without);
    ws.write("crates/middle/src/lib.rs", BROKEN);
    ws.write("crates/late/src/lib.rs", "pub fn late() {\n    base::target();\n    middle::middle();\n}\n");
    ws.write("crates/late/Cargo.toml", &package("late", &needs(&["base", "middle"])));
    assert_eq!(ws.at("references", BASE_FILE, "fn |target"), with);
    assert_eq!(ws.callers(BASE_FILE, "fn |target"), ["in_above", "in_sound", "late"]);
    assert_eq!(ws.symbols("late"), ["crates/late/src/lib.rs:1:8"]);
    ws.server.open(&ws.root.join("crates/late/src/lib.rs"));
    assert_eq!(ws.at("references", BASE_FILE, "fn |target"), with);
    assert_eq!(ws.at("definition", "crates/late/src/lib.rs", "base::|target"), ["crates/base/src/lib.rs:5:8"]);
    ws.index();
    assert_eq!(ws.at("references", BASE_FILE, "fn |target"), with);
    ws.write("crates/middle/src/lib.rs", MIDDLE);
    ws.index();
    assert_eq!(ws.at("references", BASE_FILE, "fn |target"), with);
}

/// On the new lines the texts tell more than the older index, which does not know what the new dependency has.
#[test]
fn the_new_dependency_hides_what_the_older_index_would_take() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    ws.write(SIDE_FILE, &format!("{SIDE}pub fn target() {{}}\n"));
    ws.index();
    ws.write("crates/middle/src/lib.rs", BROKEN);
    ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
    let fresh = "use base::target;\npub fn fresh() {\n    use side::*;\n    target();\n}\npub fn again() {\n    target();\n    side::side();\n}\n";
    ws.write(ABOVE_FILE, &format!("{ABOVE}{fresh}"));
    ws.index();
    ws.server.open(&ws.root.join(ABOVE_FILE));
    let of_base = ["crates/above/src/lib.rs:11:11", "crates/above/src/lib.rs:17:5", "crates/above/src/lib.rs:8:11", "crates/base/src/lib.rs:5:8", "crates/sound/src/lib.rs:8:11"];
    assert_eq!(ws.at("references", BASE_FILE, "fn |target"), of_base);
    assert_eq!(ws.at("references", SIDE_FILE, "fn |target"), ["crates/above/src/lib.rs:14:5", "crates/side/src/lib.rs:6:8"]);
    assert_eq!(rename(&mut ws, BASE_FILE, "fn |target").0, of_base);
    assert_eq!(rename(&mut ws, SIDE_FILE, "fn |side").0, ["crates/above/src/lib.rs:18:11", "crates/side/src/lib.rs:1:8"]);
}

/// A line that stayed has another item when an import around it changed.
#[test]
fn a_changed_import_reaches_the_lines_that_stayed() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    ws.write(SIDE_FILE, &format!("{SIDE}pub fn target() {{}}\npub trait Port {{}}\n"));
    let before = "use base::target;\npub fn usage() {\n    target();\n}\n";
    let by_alias = "use base as back;\nuse back::{target, Port};\npub fn usage() {\n    target();\n}\npub struct Mine;\nimpl Port for Mine {}\n";
    // With the places that are of `base` now, and those of `side`.
    let cases = [
        (before, before.replace("base", "side"), vec![], vec!["1:11", "3:5"]),
        (before, before.replace("() {\n", "() {\n    use side::*;\n"), vec!["1:11"], vec!["4:5"]),
        (by_alias, by_alias.replace("base", "side"), vec![], vec!["2:12", "4:5"]),
    ];
    for (before, now, of_base, of_side) in cases {
        ws.write("crates/middle/src/lib.rs", MIDDLE);
        ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle"])));
        ws.write(ABOVE_FILE, &before.replace("impl Port for Mine {}", "impl Port for Mine {\n    fn go(&self) {}\n}"));
        ws.index();
        ws.write("crates/middle/src/lib.rs", BROKEN);
        ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
        ws.write(ABOVE_FILE, &now);
        ws.index();
        let at = |places: &[&str], more: &[&str]| places.iter().map(|place| format!("{ABOVE_FILE}:{place}")).chain(more.iter().map(|place| place.to_string())).collect::<Vec<_>>();
        let (in_base, in_side) = (at(&of_base, &["crates/base/src/lib.rs:5:8", "crates/sound/src/lib.rs:8:11"]), at(&of_side, &["crates/side/src/lib.rs:6:8"]));
        assert_eq!(ws.at("references", BASE_FILE, "fn |target"), in_base, "{now}");
        assert_eq!(ws.at("references", SIDE_FILE, "fn |target"), in_side, "{now}");
        assert_eq!(ws.callers(BASE_FILE, "fn |target"), ["in_sound"], "{now}");
        assert_eq!(ws.callers(SIDE_FILE, "fn |target"), ["usage"], "{now}");
        assert_eq!(ws.at("definition", ABOVE_FILE, "    |target()"), ["crates/side/src/lib.rs:6:8"], "{now}");
        assert_eq!(rename(&mut ws, SIDE_FILE, "fn |target").0, in_side, "{now}");
        // What the file itself declares is the same item as before.
        assert_eq!(ws.at("references", ABOVE_FILE, "fn |usage").len(), 1, "{now}");
    }
    assert_eq!(ws.at("implementation", SIDE_FILE, "trait |Port"), [format!("{ABOVE_FILE}:7:15")]);
    assert_eq!(ws.at("implementation", BASE_FILE, "trait |Port"), ["crates/sound/src/lib.rs:3:21"]);
}

/// The same asked at the use, which the index has for an item of the other crate. A path can be on two lines, and come by an alias.
#[test]
fn questions_at_a_use_that_a_changed_import_reaches() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    ws.write(SIDE_FILE, &format!("{SIDE}pub fn target() {{}}\n"));
    let (target, declared) = ("crates/side/src/lib.rs:6:8", "fn |target");
    // With the use, what it is, where it is used, and where a rename changes it when that is not the same.
    let cases = [
        ("use base as back;\npub fn usage() {\n    back::\n        target();\n}\n", "|target()", target, vec!["4:9"], vec!["4:9"]),
        ("use base as back;\nuse back::target;\npub fn usage() {\n    target();\n}\n", "|target()", target, vec!["2:11", "4:5"], vec!["2:11", "4:5"]),
        ("use base as back;\nuse back::target as call;\npub fn usage() {\n    call();\n}\n", "|call()", target, vec!["2:11", "4:5"], vec!["2:21", "4:5"]),
        ("use base::target as r#type;\npub fn usage() {\n    r#type();\n}\n", "|r#type()", target, vec!["1:11", "3:5"], vec!["1:21", "3:5"]),
    ];
    for (before, mark, of, uses, renamed) in cases {
        ws.write("crates/middle/src/lib.rs", MIDDLE);
        ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle"])));
        ws.write(ABOVE_FILE, before);
        ws.index();
        let now = before.replace("base", "side");
        ws.write("crates/middle/src/lib.rs", BROKEN);
        ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
        ws.write(ABOVE_FILE, &now);
        ws.index();
        let at = |places: &[&str], of: &[&str]| places.iter().map(|place| format!("{ABOVE_FILE}:{place}")).chain(of.iter().map(|of| of.to_string())).collect::<Vec<_>>();
        assert_eq!(ws.at("definition", ABOVE_FILE, mark), [of], "{now}");
        for (file, mark) in [(ABOVE_FILE, mark), (SIDE_FILE, declared)] {
            assert_eq!(ws.at("references", file, mark), at(&uses, &[of]), "{now}");
            assert_eq!(ws.callers(file, mark), ["usage"], "{now}");
        }
        assert!(!ws.at("references", BASE_FILE, declared).iter().any(|place| place.contains("above")), "{now}");
        assert_eq!(ws.called(ABOVE_FILE, "fn |usage"), [of], "{now}");
        let is_alias = uses != renamed;
        assert_eq!(rename(&mut ws, ABOVE_FILE, mark).0, at(&renamed, if is_alias { &[] } else { std::slice::from_ref(&of) }), "{now}");
    }
}

/// What the standard library declares has the uses of the whole workspace there too.
#[test]
fn a_library_item_in_a_file_with_a_changed_import() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    let before = "use base::target;\npub fn usage() -> Option<u8> {\n    target();\n    Option::Some(1).or_else(|| None)\n}\n";
    ws.write(ABOVE_FILE, before);
    ws.write(SIDE_FILE, &format!("{SIDE}pub fn apart() -> Option<u8> {{\n    None.or_else(|| Some(2))\n}}\n"));
    ws.index();
    // The declaration is in no folder of the workspace.
    let uses = |ws: &mut Workspace, mark: &str| {
        let mut uses = ws.ask("references", ABOVE_FILE, mark).as_array().cloned().unwrap_or_default();
        uses.retain(|one| one["uri"].as_str().is_some_and(|uri| uri.contains("/crates/")));
        ws.places(&uses.into())
    };
    let marks = ["|Option<u8>", "|Some(1)", "|or_else", "|None)"];
    let all: Vec<_> = marks.iter().map(|mark| uses(&mut ws, mark)).collect();
    assert!(all.iter().all(|places| places.iter().any(|place| place.contains("side")) && places.iter().any(|place| place.contains("above"))), "{all:?}");
    ws.write("crates/middle/src/lib.rs", BROKEN);
    ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
    ws.write(ABOVE_FILE, &before.replace("base::target;", "base::target; use side::apart as far;"));
    ws.index();
    for (mark, places) in marks.iter().zip(all) {
        assert_eq!(uses(&mut ws, mark), places, "{mark}");
    }
}

/// Highlights asked for on a new line have the places on those that stayed, whichever file declares the item.
#[test]
fn highlights_asked_for_on_a_new_line() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    let before = "pub struct Own;\nimpl Own {\n    pub fn make() -> Self {\n        base::target();\n        Own\n    }\n}\n";
    ws.write(ABOVE_FILE, before);
    ws.index();
    ws.write("crates/middle/src/lib.rs", BROKEN);
    ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
    for import in ["", "use side::*;"] {
        ws.write(ABOVE_FILE, &format!("{import}{before}pub fn late(_: Own) {{\n    base::target(); // late\n}}\n"));
        ws.index();
        let mut lines = |mark: &str| {
            let shown = ws.ask("documentHighlight", ABOVE_FILE, mark);
            let mut lines: Vec<u64> = shown.as_array().into_iter().flatten().filter_map(|one| one["range"]["start"]["line"].as_u64()).collect();
            lines.sort_unstable();
            lines
        };
        assert_eq!(lines("late(_: |Own"), [0, 1, 2, 4, 7], "{import}");
        assert_eq!(lines("base::|target(); // late"), [3, 8], "{import}");
    }
}

/// What stands between the names of a path does not hide the first ones.
#[test]
fn a_path_with_a_comment_in_it() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    let before =
        "use base::target;\npub mod other {\n    pub fn target() {}\n}\npub fn usage() {\n    target();\n    other /* a */ :: // b::\n        /* c */ target(); // own\n}\n";
    ws.write(ABOVE_FILE, before);
    ws.index();
    ws.write("crates/middle/src/lib.rs", BROKEN);
    ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
    ws.write(ABOVE_FILE, &format!("use side::side as far; {before}"));
    ws.index();
    let own = ["crates/above/src/lib.rs:3:12", "crates/above/src/lib.rs:8:17"];
    assert_eq!(ws.at("definition", ABOVE_FILE, "|target(); // own"), own[..1]);
    assert_eq!(rename(&mut ws, ABOVE_FILE, "|target(); // own").0, own);
    let of_base = ["crates/above/src/lib.rs:1:34", "crates/above/src/lib.rs:6:5", "crates/base/src/lib.rs:5:8", "crates/sound/src/lib.rs:8:11"];
    assert_eq!(rename(&mut ws, BASE_FILE, "fn |target").0, of_base);
}

/// An import that has nothing to do with the type does not change which `impl` of it a use is about.
#[test]
fn a_use_of_one_of_several_impls_in_a_file_with_a_changed_import() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    let of_others = "impl Real<u32> {\n    pub fn target() {}\n}\npub fn usage() {\n    Back::target();\n}\n";
    let before = format!("\npub struct Real<T>(T);\npub type Back = Real<u8>;\nimpl Back {{\n    pub fn target() {{}}\n}}\n{of_others}");
    ws.write(ABOVE_FILE, &before);
    ws.index();
    ws.write("crates/middle/src/lib.rs", BROKEN);
    ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
    ws.write(ABOVE_FILE, &format!("use side::side as far;{before}"));
    ws.index();
    let own = ["crates/above/src/lib.rs:11:11", "crates/above/src/lib.rs:5:12"];
    assert_eq!(ws.at("definition", ABOVE_FILE, "Back::|target"), own[1..]);
    assert_eq!(rename(&mut ws, ABOVE_FILE, "Back::|target").0, own);
}

/// A rename that would leave the name it is asked at is refused, as in code without an index or in the call of a macro.
#[test]
fn a_rename_that_cannot_change_the_name_it_is_asked_at() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    ws.write(SIDE_FILE, &format!("{SIDE}pub fn target() {{}}\n"));
    let before = "use base::target;\nmacro_rules! call {\n    ($f:path) => {\n        $f()\n    };\n}\npub fn usage() {\n    call!(target);\n}\n";
    ws.write(ABOVE_FILE, before);
    ws.index();
    ws.write("crates/middle/src/lib.rs", BROKEN);
    ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
    ws.write(ABOVE_FILE, &before.replace("base", "side"));
    ws.write("crates/late/Cargo.toml", &package("late", &needs(&["middle", "side"])));
    ws.write("crates/late/src/lib.rs", "pub fn usage() {\n    side::side();\n}\n");
    ws.index();
    ws.server.open(&ws.root.join(ABOVE_FILE));
    for (file, mark) in [(ABOVE_FILE, "call!(|target"), ("crates/late/src/lib.rs", "side::|side")] {
        ws.server.shown.clear();
        let why = refusal(&mut ws, file, mark);
        assert!(why.contains("it is not known what the one in line"), "{why}");
        assert!(ws.server.shown.is_empty(), "{:?}", ws.server.shown);
    }
}

/// With a `*` from the new dependency a use is another item than before, and the import of the old one stays.
#[test]
fn a_rename_at_a_use_that_a_new_import_hides_the_old_item_from() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    ws.write(SIDE_FILE, &format!("{SIDE}pub fn target() {{}}\n"));
    let before = "use base::target;\npub fn usage() {\n    target();\n}\n";
    ws.write(ABOVE_FILE, before);
    ws.index();
    ws.write("crates/middle/src/lib.rs", BROKEN);
    ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
    ws.write(ABOVE_FILE, &before.replace("() {\n", "() {\n    use side::*;\n"));
    ws.index();
    let of_side = ["crates/above/src/lib.rs:4:5", "crates/side/src/lib.rs:6:8"];
    assert_eq!(ws.at("references", ABOVE_FILE, "|target()"), of_side);
    assert_eq!(rename(&mut ws, ABOVE_FILE, "|target()").0, of_side);
    assert_eq!(ws.called(ABOVE_FILE, "fn |usage"), ["crates/side/src/lib.rs:6:8"]);
}

/// A closed file changed on disk: its items are on other lines than in the index.
#[test]
fn the_definition_in_a_closed_file_that_changed() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(BROKEN) else { return };
    ws.server.open(&ws.root.join(ABOVE_FILE));
    ws.write(BASE_FILE, &BASE.replace("pub fn target", "pub fn unrelated() {}\npub fn target"));
    assert_eq!(ws.at("definition", ABOVE_FILE, "base::|target"), ["crates/base/src/lib.rs:6:8"]);
    assert_eq!(ws.at("references", ABOVE_FILE, "base::|target").len(), 3);
    // The item is gone.
    ws.write(BASE_FILE, "pub fn unrelated() {}\npub fn another() {}\n\n\npub fn other() {}\n");
    assert_eq!(ws.at("definition", ABOVE_FILE, "base::|target"), Vec::<String>::new());
}

/// The index has an item of the same file on another line than the text of now.
#[test]
fn questions_about_an_item_of_the_changed_file_itself() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace(MIDDLE) else { return };
    let before = "pub mod part;\npub trait Local {}\npub struct Own;\nimpl Local for Own {}\npub fn helper() {}\npub fn usage() {\n    helper();\n}\n";
    let more = "pub struct Late;\nimpl Local for Late {}\npub fn late() {\n    helper(); // late\n    side::side();\n}\n";
    ws.write("crates/above/src/part.rs", "use crate::helper;\npub struct Two;\nimpl crate::Local for Two {}\npub fn part() {\n    helper();\n}\n");
    let at = |places: &[&str]| places.iter().map(|place| format!("crates/above/src/{place}")).collect::<Vec<_>>();
    // With a `*` all lines are read anew, and else the new ones.
    for import in ["use side::*;", "use side::Given;"] {
        ws.write("crates/middle/src/lib.rs", MIDDLE);
        ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle"])));
        ws.write(ABOVE_FILE, before);
        ws.index();
        ws.write("crates/middle/src/lib.rs", BROKEN);
        ws.write("crates/above/Cargo.toml", &package("above", &needs(&["base", "middle", "side"])));
        ws.write(ABOVE_FILE, &format!("{import}\n\n{before}{more}"));
        ws.index();
        let uses = at(&["lib.rs:14:5", "lib.rs:7:8", "lib.rs:9:5", "part.rs:1:12", "part.rs:5:5"]);
        for mark in ["fn |helper", "    |helper();\n", "    |helper(); // late"] {
            assert_eq!(ws.at("definition", ABOVE_FILE, mark), at(&["lib.rs:7:8"]), "{import} {mark}");
            assert_eq!(ws.at("references", ABOVE_FILE, mark), uses, "{import} {mark}");
            assert_eq!(ws.callers(ABOVE_FILE, mark), ["late", "part", "usage"], "{import} {mark}");
            assert_eq!(rename(&mut ws, ABOVE_FILE, mark).0, uses, "{import} {mark}");
        }
        for mark in ["trait |Local", "impl |Local for Own", "impl |Local for Late"] {
            assert_eq!(ws.at("implementation", ABOVE_FILE, mark), at(&["lib.rs:12:16", "lib.rs:6:16", "part.rs:3:23"]), "{import} {mark}");
        }
    }
}
