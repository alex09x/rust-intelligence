/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Questions about an item while crates that use it have no index, since another one that they need does not compile. In the texts below
//! `«name»` is a place that the answers have to have, and a name without the marks is one of something else, or one that no text tells.

use super::asked_workspace::{package, Workspace};
use super::failed_build_tests::write;
use super::lock_indexer_test;
use serde_json::json;
use std::collections::BTreeMap;

const BROKEN: &str = "pub fn broken() -> u8 {\n    \"text\"\n}\n";
const MENDED: &str = "pub fn broken() -> u8 {\n    1\n}\n";

const LOW: &str = "pub fn «tested»() {}
pub struct «Made» {
    pub «size»: u8,
}
impl «Made» {
    pub fn «made»() -> Self {
        Self { «size»: 1 }
    }
}
pub mod deep {
    pub use super::«tested» as given;
    pub fn «below»() {}
}
pub trait «Work» {
    fn «work»(&self);
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Own;
    impl «Work» for Own {
        fn «work»(&self) {}
    }
    #[test]
    fn in_tests() {
        «tested»();
        broken::broken();
    }
}
pub fn low() {}
";
const MAIN: &str = "mod other;
mod part;
use low::*;
fn main() {
    part::run();
    «tested»();
    «Made»::«made»();
    crate::outer();
}
fn outer() {}
";
const PART: &str = "use low::deep::{self, «below» as lower};
use low::{«tested», «Made», «Work» as Works};
pub fn run() {
    «tested»();
    lower();
    deep::«below»();
    let made = «Made» { «size»: 1 };
    broken::broken();
    drop(made.size);
}
pub struct Mine;
impl Works for Mine {
    fn «work»(&self) {}
}
mod inside {
    use super::*;
    fn inner() {
        «tested»();
        super::super::part::«tested»();
    }
}
";
/// Everything here has a name of the library and is something else.
const OTHER: &str = "fn tested() {}
struct Made {
    size: u8,
}
trait Work {
    fn work(&self);
}
impl Work for Made {
    fn work(&self) {
        tested();
        crate::other::tested();
        let below = Made { size: 1 };
        drop(below);
        elsewhere::made();
    }
}
mod elsewhere {
    pub fn made() {}
}
// tested()
const TEXT: &str = \"tested\";
";
/// This one has the library under another name, hands on what it has, and one crate uses it that has no index either.
const HANDS_ON: &str = "pub use renamed::«tested»;
pub mod all {
    pub use renamed::*;
}
pub fn own() {
    crate::«tested»();
    self::all::«tested»();
    broken::broken();
}
";
const LAST: &str = "pub fn last() {
    hands_on::«tested»();
    hands_on::all::«Made»::«made»();
    ::hands_on::all::deep::«below»();
}
";
const SCRIPT: &str = "fn main() {\n    low::«tested»();\n    broken::broken();\n}\n";
const ALL: &str = "#[test]\nfn all() {\n    low::«tested»();\n    broken::broken();\n}\n";
const ROOT: &str = "pub fn outer() {}\npub fn in_root() {\n    low::«tested»();\n    outer();\n}\n";

const FILES: [(&str, &str); 9] = [
    ("src/lib.rs", ROOT),
    ("low/src/lib.rs", LOW),
    ("low/tests/all.rs", ALL),
    ("program/src/main.rs", MAIN),
    ("program/src/part.rs", PART),
    ("program/src/other.rs", OTHER),
    ("hands-on/src/lib.rs", HANDS_ON),
    ("last/src/lib.rs", LAST),
    ("script/build.rs", SCRIPT),
];

fn plain(text: &str) -> String {
    text.replace(['«', '»'], "")
}

/// Where the texts have `«name»`: `file:line:column`, from 1.
fn marked(name: &str) -> Vec<String> {
    let mark = format!("«{name}»");
    let of_line = |(file, number, line): (&str, usize, &str)| {
        let at = |(at, _): (usize, &str)| format!("{file}:{}:{}", number + 1, plain(&line[..at]).len() + 1);
        line.match_indices(&mark).map(at).collect::<Vec<_>>()
    };
    let mut found: Vec<String> = FILES.iter().flat_map(|(file, text)| text.lines().enumerate().map(move |(number, line)| (*file, number, line))).flat_map(of_line).collect();
    found.sort();
    found
}

fn workspace() -> Option<Workspace> {
    let of = |folder: &str| format!("{{ path = \"../{folder}\" }}");
    let members = "[workspace]\nresolver = \"2\"\nmembers = [\"broken\", \"low\", \"program\", \"hands-on\", \"last\", \"script\"]\n";
    let (broken, low) = (of("broken"), of("low"));
    let packages = [
        ("broken", String::new()),
        ("low", format!("[dev-dependencies]\nbroken = {broken}\n")),
        ("program", format!("[dependencies]\nbroken = {broken}\nlow = {low}\n")),
        ("hands-on", format!("[dependencies]\nbroken = {broken}\nrenamed = {{ path = \"../low\", package = \"low\" }}\n")),
        ("last", format!("[dependencies]\nhands-on = {}\n", of("hands-on"))),
        ("script", format!("[build-dependencies]\nbroken = {broken}\nlow = {low}\n")),
    ];
    let mut texts: BTreeMap<String, String> = packages.iter().map(|(folder, rest)| (format!("{folder}/Cargo.toml"), package(folder, rest))).collect();
    texts.insert("Cargo.toml".to_string(), package("outside", &format!("{members}[dependencies]\nlow = {{ path = \"low\" }}\n")));
    texts.extend(FILES.map(|(file, text)| (file.to_string(), plain(text))));
    texts.insert("broken/src/lib.rs".to_string(), BROKEN.to_string());
    texts.insert("script/src/lib.rs".to_string(), "pub fn script() {}\n".to_string());
    Workspace::new("ridx_unread_crates", texts)
}

/// The answers about each item of the library are the marked places.
fn check_uses(ws: &mut Workspace, when: &str) {
    for (name, mark) in [
        ("tested", "pub fn |tested"),
        ("Made", "pub struct |Made"),
        ("size", "pub |size"),
        ("made", "pub fn |made"),
        ("below", "pub fn |below"),
        ("Work", "pub trait |Work"),
        ("work", "fn |work(&self);"),
    ] {
        let mut found = ws.at("references", "low/src/lib.rs", mark);
        // The other names that it has are uses too.
        found.retain(|place| !["low/src/lib.rs:7:9", "low/src/lib.rs:6:22", "program/src/part.rs:5:5", "program/src/part.rs:12:6"].contains(&place.as_str()));
        let mut expected = marked(name);
        // By the type of what is before the dot: no text tells that.
        expected.extend((name == "size" && when == "mended").then(|| "program/src/part.rs:9:15".to_string()));
        expected.retain(|place| !["low/src/lib.rs:7:9", "low/src/lib.rs:6:22"].contains(&place.as_str()));
        assert_eq!(found, expected, "{name}, {when}");
    }
}

#[test]
fn references_are_found_in_crates_without_an_index() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace() else { return };
    check_uses(&mut ws, "closed");
    for (file, text) in FILES {
        ws.server.open_with(&ws.root.join(file), &plain(text));
    }
    check_uses(&mut ws, "open");
}

/// Each place is there once, also when there is an index of some of the code by then.
#[test]
fn a_place_is_there_once_when_the_crates_get_their_index() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace() else { return };
    check_uses(&mut ws, "before");
    ws.write("broken/src/lib.rs", MENDED);
    ws.index();
    check_uses(&mut ws, "mended");
}

#[test]
fn implementations_callers_and_symbols_are_found_there() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace() else { return };
    let low = "low/src/lib.rs";
    assert_eq!(ws.at("implementation", low, "pub trait |Work"), ["low/src/lib.rs:21:19", "program/src/part.rs:12:16"]);
    assert_eq!(ws.at("implementation", low, "fn |work(&self);"), ["low/src/lib.rs:22:12", "program/src/part.rs:13:8"]);
    assert_eq!(ws.callers(low, "pub fn |tested"), ["all", "in_root", "in_tests", "inner", "last", "main", "main", "own", "run"]);
    assert_eq!(ws.callers(low, "pub fn |below"), ["last", "run"]);
    assert_eq!(ws.symbols("run"), ["program/src/part.rs:3:8"]);
    assert_eq!(ws.symbols("own"), ["hands-on/src/lib.rs:5:8"]);
    assert_eq!(ws.symbols("in_tests"), ["low/src/lib.rs:25:8"]);
    assert_eq!(ws.symbols("in_root"), ["src/lib.rs:2:8"]);
    // The library has an index and its tests have none: what is new in the text is there once.
    ws.server.open_with(&ws.root.join(low), &(plain(LOW) + "pub fn added() {}\n"));
    assert_eq!(ws.symbols("added"), [format!("{low}:{}:8", LOW.lines().count() + 1)]);
}

/// The other side: the code asked about has no index, and neither has what it declares.
#[test]
fn questions_are_answered_in_crates_without_an_index() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace() else { return };
    let (main, part, other) = ("program/src/main.rs", "program/src/part.rs", "program/src/other.rs");
    assert_eq!(ws.at("definition", part, "    |tested();\n    lower"), ["low/src/lib.rs:1:8"]);
    assert_eq!(ws.at("definition", "last/src/lib.rs", "all::Made::|made"), ["low/src/lib.rs:6:12"]);
    let shown = ws.ask("hover", part, "    |tested();\n    lower");
    assert!(shown["contents"]["value"].as_str().is_some_and(|text| text.contains("pub fn tested()")), "{shown}");
    assert_eq!(shown["range"], json!({ "start": { "line": 3, "character": 4 }, "end": { "line": 3, "character": 10 } }));
    // A word in a comment or a string is no name.
    assert_eq!(ws.at("definition", other, "// |tested"), Vec::<String>::new());
    assert_eq!(ws.at("definition", other, "\"|tested"), Vec::<String>::new());
    // Not the function of the package around this one.
    assert_eq!(ws.at("definition", main, "crate::|outer"), ["program/src/main.rs:10:4"]);
    assert_eq!(ws.at("definition", main, "part::|run"), ["program/src/part.rs:3:8"]);
    assert_eq!(ws.at("references", part, "    |tested();\n    lower"), marked("tested"));
    assert_eq!(ws.at("references", part, "pub fn |run"), ["program/src/main.rs:5:11", "program/src/part.rs:3:8"]);
    assert_eq!(ws.at("references", main, "fn |outer"), ["program/src/main.rs:10:4", "program/src/main.rs:8:12"]);
    assert_eq!(ws.at("references", other, "fn |tested"), ["program/src/other.rs:10:9", "program/src/other.rs:11:23", "program/src/other.rs:1:4"]);
    assert_eq!(ws.at("references", "src/lib.rs", "pub fn |outer"), ["src/lib.rs:1:8", "src/lib.rs:4:5"]);
    assert_eq!(ws.callers(part, "pub fn |run"), ["main"]);
}

/// The texts are the ones of now: what the client has open, and what is on disk.
#[test]
fn the_texts_of_crates_without_an_index_are_read_anew() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace() else { return };
    let last = |ws: &mut Workspace| ws.at("references", "low/src/lib.rs", "pub fn |tested").into_iter().filter(|place| place.starts_with("last")).collect::<Vec<_>>();
    assert_eq!(last(&mut ws), ["last/src/lib.rs:2:15"]);
    let uri = ws.server.open_with(&ws.root.join("last/src/lib.rs"), "\nmod more;\npub fn last() {\n    hands_on::tested();\n}\n");
    assert_eq!(last(&mut ws), ["last/src/lib.rs:4:15"]);
    ws.server.notify(json!({ "method": "textDocument/didClose", "params": { "textDocument": { "uri": uri } } }));
    write(&ws.root, "last/src/lib.rs", "mod more;\nuse more::tested;\npub fn last() {\n    tested();\n}\n");
    write(&ws.root, "last/src/more.rs", "pub use hands_on::tested;\n");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(last(&mut ws), ["last/src/lib.rs:2:11", "last/src/lib.rs:4:5", "last/src/more.rs:1:19"]);
}

/// What a crate can name is in its `Cargo.toml`, which can be written after the index.
#[test]
fn a_new_dependency_of_a_crate_without_an_index_is_known() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace() else { return };
    let of_last = |places: Vec<String>| places.into_iter().filter(|place| place.starts_with("last")).collect::<Vec<_>>();
    assert_eq!(of_last(ws.at("references", "low/src/lib.rs", "pub fn |below")), ["last/src/lib.rs:4:28"]);
    let manifest = std::fs::read_to_string(ws.root.join("last/Cargo.toml")).unwrap() + "low = { path = \"../low\" }\n";
    write(&ws.root, "last/src/lib.rs", "pub fn last() {\n    low::deep::below();\n}\n");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(of_last(ws.at("references", "low/src/lib.rs", "pub fn |below")), Vec::<String>::new());
    write(&ws.root, "last/Cargo.toml", &manifest);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(of_last(ws.at("references", "low/src/lib.rs", "pub fn |below")), ["last/src/lib.rs:2:16"]);
}

/// `low` in front of `::` is the crate: a function cannot be there.
#[test]
fn a_function_with_the_name_of_its_crate() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace() else { return };
    let of_program = |places: Vec<String>| places.into_iter().filter(|place| place.starts_with("program/src/part")).collect::<Vec<_>>();
    ws.server.open_with(&ws.root.join("program/src/part.rs"), "use low::low;\npub fn run() {\n    low();\n    low::tested();\n    low::low();\n}\n");
    let expected = ["program/src/part.rs:1:10", "program/src/part.rs:3:5", "program/src/part.rs:5:10"];
    assert_eq!(of_program(ws.at("references", "low/src/lib.rs", "pub fn |low")), expected);
    assert_eq!(of_program(ws.at("references", "low/src/lib.rs", "pub fn |tested")), ["program/src/part.rs:4:10"]);
}

/// Imports and types can lead back to themselves, and to one module on many ways.
#[test]
fn imports_that_lead_in_a_circle_end() {
    let _lock = lock_indexer_test();
    let Some(mut ws) = workspace() else { return };
    let modules = |body: &dyn Fn(usize) -> String| (0..12).map(|number| format!("pub mod m{number} {{\n{}}}\n", body(number))).collect::<String>();
    let all_of_all = modules(&|own| (0..12).filter(|other| *other != own).map(|other| format!("    pub use super::m{other}::*;\n")).collect());
    for text in [
        "pub enum Kind { One }\nuse self::Kind::*;\nuse inside::*;\nmod inside {\n    pub use super::*;\n    pub use super::Kind::*;\n}\nfn last() {\n    none();\n}\n".to_string(),
        "pub struct Kind;\nimpl Kind::Kind {\n    fn Kind() {}\n    fn none() {}\n}\nfn last() {\n    Kind::none();\n    Kind::Kind::none();\n}\n".to_string(),
        "use one::none;\nmod one {\n    pub use super::two::none;\n}\nmod two {\n    pub use super::one::none;\n}\nfn last() {\n    none();\n}\n".to_string(),
        all_of_all + "use m1::*;\nfn last() {\n    none();\n}\n",
    ] {
        let start = std::time::Instant::now();
        let uri = ws.server.open_with(&ws.root.join("last/src/lib.rs"), &text);
        let line = text.lines().position(|line| line.contains(" none();") || line.contains("::none();")).unwrap();
        let character = text.lines().nth(line).unwrap().find("none").unwrap();
        ws.server.definition(&uri, line as u32, character as u32);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}: {text}", start.elapsed());
        ws.server.notify(json!({ "method": "textDocument/didClose", "params": { "textDocument": { "uri": uri } } }));
    }
}
