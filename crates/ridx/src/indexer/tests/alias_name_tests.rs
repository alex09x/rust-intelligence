/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A name that a `use … as` gives is renamed where it is that name, in all files, and nowhere else (issue #116). In the texts below each
//! place of a name has the number of the item or the `use` it goes by in front.

use super::lsp_server::place;
use super::open_project::Project;
use super::*;
use crate::lsp::editing::ident::apply_workspace_text_edits_to_content;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const LIB: &str = "pub mod many;
mod store {
    pub struct Record(pub u8);
    pub fn made() -> Record {
        Record(1)
    }
    pub struct Spare(pub u8);
}
pub use store::Record as ¹Item;
pub use store::made;

pub mod shop {
    pub struct ²Item {
        pub price: u8,
    }
    pub fn sell(item: ²Item) -> u8 {
        item.price
    }
}

pub fn local(item: ¹Item) -> u8 {
    let again: self::¹Item = ¹Item(item.0);
    made();
    r#made();
    crate::r#made().0 + again.0
}
#[macro_export]
macro_rules! item {
    ($e:expr) => {
        $crate::¹Item($e)
    };
}
macro_rules! once {
    ($($item:item)*) => { $($item)* };
}
once! {
    mod within {
        pub struct Kept;
    }
    pub use within::Kept as ³Held;
}
pub fn held() -> ³Held {
    ³Held
}
";

/// Several modules give one item the same name, each for itself.
const MANY: &str = "pub fn third() -> u8 {
    use crate::store::Record as ³Row;
    let row = ³Row(1);
    macro_rules! row {
        ($e:expr) => {
            ³Row($e)
        };
    }
    row!(row.0).0
}

use crate::store::Record as ¹Row;

pub fn first(row: ¹Row) -> ¹Row {
    row
}

pub mod second {
    use crate::store::{made as build, Record as ²Row};
    pub fn second(row: ²Row) -> ²Row {
        let _ = row;
        build()
    }
    pub mod inner {
        use super::²Row;
        pub fn inner(row: ²Row) -> super::²Row {
            ²Row(row.0)
        }
        #[cfg(any())]
        fn off(row: ²Row) {}
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn row() {
            assert_eq!(²Row(1).0, build().0);
        }
    }
}

#[cfg(not(any()))]
use crate::store as ⁴imp;
#[cfg(any())]
use crate::shop as ⁴imp;
pub fn fourth() -> u8 {
    ⁴imp::made().0
}
pub mod shown {
    pub use crate::store::Record as ⁵Row;
}
pub fn fifth() -> u8 {
    use shown::*;
    ⁵Row(5).0
}
";

const USER: &str = "use app::{made, ¹Item};

fn uses(item: ¹Item, sold: app::shop::²Item) -> u8 {
    let other = app::¹Item(sold.price);
    let same: ¹Item = made();
    item.0 + other.0 + same.0 + app::item!(1).0
}

mod inner {
    use app::shop::²Item;
    pub fn sells(item: ²Item) -> u8 {
        app::shop::sell(item)
    }
}
";

const MARKS: [char; 5] = ['¹', '²', '³', '⁴', '⁵'];

fn plain(text: &str) -> String {
    text.replace(MARKS, "")
}

fn project() -> Option<Project> {
    Project::new(&[("lib.rs", &plain(LIB)), ("many.rs", &plain(MANY)), ("../tests/user.rs", &plain(USER))])
}

/// The answer to `method` at `byte` of `text`, the file `file`.
fn ask(project: &mut Project, method: &str, (file, text, byte): (&str, &str, usize), new_name: &str) -> Value {
    let before = &text[..byte];
    let start = before.rfind('\n').map_or(0, |end| end + 1);
    let uri = path_to_uri(project.src.join(file).canonicalize().unwrap().to_str().unwrap());
    let at = json!({ "line": before.matches('\n').count(), "character": before[start..].encode_utf16().count() });
    project.server.send(json!({ "method": method, "params": { "textDocument": { "uri": uri }, "position": at, "newName": new_name } }))
}

/// The texts of `files` after the edits of `answer`.
fn after(files: &BTreeMap<String, String>, answer: &Value, asked: &str) -> BTreeMap<String, String> {
    let mut texts = files.clone();
    let result = &answer["result"];
    let documents = result["documentChanges"].as_array().into_iter().flatten().map(|document| (document["textDocument"]["uri"].as_str().unwrap().to_string(), &document["edits"]));
    let changes = result["changes"].as_object().into_iter().flatten().map(|(uri, edits)| (uri.clone(), edits));
    let edits: BTreeMap<String, &Value> = documents.chain(changes).collect();
    assert!(!edits.is_empty(), "{asked}: {answer}");
    for (uri, edits) in edits {
        let name = std::path::Path::new(&uri_to_path(&uri)).file_name().unwrap().to_str().unwrap().to_string();
        let text = texts.get_mut(&name).unwrap_or_else(|| panic!("{asked}: {answer}"));
        *text = apply_workspace_text_edits_to_content(text, edits.as_array().unwrap()).unwrap();
    }
    texts
}

/// Renames the name `name` with the number `mark` from each of its places, and compares the texts with what they are to be then.
fn rename_from_everywhere(project: &mut Project, files: &[(&str, &str)], mark: char, name: &str) {
    let marked = format!("{mark}{name}");
    let own = |path: &str| path.rsplit('/').next().unwrap().to_string();
    let before: BTreeMap<String, String> = files.iter().map(|(file, text)| (own(file), plain(text))).collect();
    let expected: BTreeMap<String, String> = files.iter().map(|(file, text)| (own(file), plain(&text.replace(&marked, "renamed")))).collect();
    let mut places = 0;
    for (file, text) in files {
        for (at, _) in text.match_indices(&marked) {
            let byte = plain(&text[..at]).len();
            let asked = format!("{marked} at byte {byte} of {file}");
            let answer = ask(project, "textDocument/prepareRename", (file, &before[&own(file)], byte), "");
            assert_eq!(answer["result"]["placeholder"], name, "{asked}: {answer}");
            let answer = ask(project, "textDocument/rename", (file, &before[&own(file)], byte), "renamed");
            assert_eq!(after(&before, &answer, &asked), expected, "{asked}");
            places += 1;
        }
    }
    assert!(places > 1, "{marked}");
}

#[test]
fn a_name_given_by_a_use_is_renamed_where_it_is_that_name() {
    let _lock = lock_indexer_test();
    let Some(mut project) = project() else { return };
    let files = [("lib.rs", LIB), ("../tests/user.rs", USER)];
    for (mark, name) in [('¹', "Item"), ('²', "Item"), ('³', "Held")] {
        rename_from_everywhere(&mut project, &files, mark, name);
    }
    for (mark, name) in [('¹', "Row"), ('²', "Row"), ('³', "Row"), ('⁴', "imp"), ('⁵', "Row")] {
        rename_from_everywhere(&mut project, &[("many.rs", MANY)], mark, name);
    }
    // New text goes by the `use` that is there, too.
    let row = |mark: char| format!("(row: {mark}Row) -> {mark}Row {{\n        {mark}Row(row.0)\n    }}\n");
    let many = MANY.replacen("    pub mod inner {\n", &format!("    fn anew{}    pub mod inner {{\n", row('²')), 1).replacen(
        "        use super::*;\n",
        &format!("        use super::*;\n        fn anew{}", row('²')),
        1,
    );
    let many = format!("{many}fn anew{}fn shown_one(row: shown::⁵Row) -> self::¹Row {{\n    row\n}}\n", row('¹'));
    project.open("many.rs", &plain(&many));
    for mark in ['¹', '²', '³', '⁵'] {
        rename_from_everywhere(&mut project, &[("many.rs", &many)], mark, "Row");
    }
    // In another file, too.
    let lib = format!("{LIB}use store::Record as ¹Row;\nfn anew{}", row('¹'));
    project.open("lib.rs", &plain(&lib));
    rename_from_everywhere(&mut project, &[("lib.rs", &lib)], '¹', "Row");
}

#[test]
fn a_name_given_by_a_use_is_renamed_in_text_that_is_not_saved() {
    let _lock = lock_indexer_test();
    let Some(mut project) = project() else { return };
    let typed = "pub mod many;\npub fn typed(of: ¹Item) -> (¹Item, shop::²Item) {\n    let made: ¹Item = ¹Item(1);\n    (made, shop::²Item { price: of.0 })\n}\n";
    let lib = LIB.replacen("pub mod many;\n", typed, 1);
    project.open("lib.rs", &plain(&lib));
    for (mark, name) in [('¹', "Item"), ('²', "Item")] {
        rename_from_everywhere(&mut project, &[("lib.rs", &lib), ("../tests/user.rs", USER)], mark, name);
    }
    // The index does not have the name yet.
    let fresh = "mod fresh {\n    use crate::{made as ³build, shop::sell as ⁴trade};\n    pub fn fresh() -> u8 {\n        let build = ³build().0;\n        ⁴trade(crate::shop::Item { price: self::³build().0 + build })\n    }\n    mod trade {}\n    pub fn hides() -> u8 {\n        fn build() -> u8 {\n            4\n        }\n        build()\n    }\n}\n";
    let lib = format!("{LIB}{fresh}");
    project.open("lib.rs", &plain(&lib));
    for (mark, name) in [('³', "build"), ('⁴', "trade")] {
        rename_from_everywhere(&mut project, &[("lib.rs", &lib)], mark, name);
    }
}

/// What the index has of a name counts, however the text around it was edited.
#[test]
fn a_name_given_by_a_use_is_renamed_after_its_use_was_edited() {
    let _lock = lock_indexer_test();
    let Some(mut project) = project() else { return };
    let given = "pub use store::Record as ¹Item;\npub use store::made;\n";
    let edited = |new: &str| {
        assert!(LIB.contains(given));
        LIB.replacen(given, new, 1)
    };
    let user =
        USER.replacen("mod inner {", "fn more(item: app::¹Item) -> (u8, app::shop::²Item) {\n    (app::¹Item(item.0).0, app::shop::²Item { price: 1 })\n}\n\nmod inner {", 1);
    let files = |project: &mut Project, lib: &str, user: &str| {
        project.open("lib.rs", &plain(lib));
        project.server.open_with(&project.src.join("../tests/user.rs").canonicalize().unwrap(), &plain(user));
    };
    // On a line with more, on another one, and for another item than before.
    let moved = edited("pub use store::made;\n") + "pub fn anew(item: crate::¹Item) -> self::¹Item {\n    item\n}\npub use store::Record as ¹Item;\n";
    let other = edited("pub use store::{made, Spare as ¹Item};\n").replacen("$crate::¹Item($e)", "$crate::made($e)", 1);
    let more = edited("pub use store::{made, Record as ¹Item};\n");
    for (lib, user, marks) in [(&more, &user[..], &['¹', '²'][..]), (&moved, &user, &['¹', '²']), (&other, USER, &['¹'])] {
        files(&mut project, lib, user);
        for &mark in marks {
            rename_from_everywhere(&mut project, &[("lib.rs", lib), ("../tests/user.rs", user)], mark, "Item");
        }
    }
    // New text of another crate still has the name for the item before.
    files(&mut project, &other, &user);
    let other = plain(&other);
    let answer = ask(&mut project, "textDocument/rename", ("lib.rs", &other, other.find("Item").unwrap()), "renamed");
    assert!(answer["error"]["message"].as_str().is_some_and(|why| why.starts_with("Cannot tell whether `Item` in line 9 of ")), "{answer}");
    // A new name, in two files that are not saved. A module of one has such a name for the item already.
    let lib = format!("{LIB}pub use store::made as ³build;\n");
    let many = format!("{MANY}pub mod fifth {{\n    use crate::³build;\n    pub fn fifth() -> u8 {{\n        ³build().0 + crate::³build().0\n    }}\n}}\n");
    files(&mut project, &lib, USER);
    project.open("many.rs", &plain(&many));
    rename_from_everywhere(&mut project, &[("lib.rs", &lib), ("many.rs", &many)], '³', "build");
    let answer = ask(&mut project, "textDocument/rename", ("many.rs", &plain(&many), plain(&many).rfind("build").unwrap()), "no name");
    assert!(answer["error"]["message"].as_str().is_some_and(|why| why.starts_with("Invalid name")), "{answer}");
}

/// `use made as made` gives the item its own name again.
#[test]
fn a_name_that_a_use_gives_again_is_that_of_the_item() {
    let _lock = lock_indexer_test();
    let lib =
        "mod store {\n    pub struct ¹Record(pub u8);\n}\npub use store::¹Record as ¹Record;\npub fn sell(item: ¹Record) -> crate::¹Record {\n    store::¹Record(item.0)\n}\n";
    let Some(mut project) = Project::new(&[("lib.rs", &plain(lib))]) else { return };
    rename_from_everywhere(&mut project, &[("lib.rs", lib)], '¹', "Record");
    let lib = format!("{}pub fn more() -> ¹Record {{\n    ¹Record(1)\n}}\n", lib.replacen("pub use store::¹Record as ¹Record;", "pub use store::{¹Record as ¹Record};", 1));
    project.open("lib.rs", &plain(&lib));
    rename_from_everywhere(&mut project, &[("lib.rs", &lib)], '¹', "Record");
}

#[test]
fn the_uses_of_an_item_are_those_under_its_other_names_too() {
    let _lock = lock_indexer_test();
    let Some(mut project) = project() else { return };
    let references = |project: &mut Project, text: &str, mark: &str| -> Vec<String> {
        let (line, character) = place(text, mark);
        let uri = path_to_uri(project.src.join("lib.rs").to_str().unwrap());
        let at = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character }, "context": { "includeDeclaration": false } });
        let found = project.server.send(json!({ "method": "textDocument/references", "params": at }));
        let mut found: Vec<String> =
            found["result"].as_array().unwrap_or_else(|| panic!("{found}")).iter().map(|r| r["uri"].as_str().unwrap().rsplit('/').next().unwrap().to_string()).collect();
        found.sort();
        found
    };
    let count = |found: Vec<String>| ["lib.rs", "many.rs", "user.rs"].map(|file| found.iter().filter(|of| *of == file).count());
    let lib = plain(LIB);
    let given = |text: &str, names: &[&str]| names.iter().map(|name| text.matches(name).count()).sum::<usize>();
    // In the body of a macro and behind a `#[cfg]` the index has none.
    let expected = [given(LIB, &["¹Item"]) - 2 + 3, given(MANY, &["¹Row", "²Row", "³Row", "⁵Row"]) - 6 + 4, given(USER, &["¹Item"])];
    assert_eq!(count(references(&mut project, &lib, "pub struct |Record")), expected);
    // `made()`, `r#made()` and `crate::r#made()`, the `use`, and what `build` and `imp::made` are.
    assert_eq!(count(references(&mut project, &lib, "pub fn |made")), [4, 4, 2]);
    // By a new name in text that is not saved, and by one that the index has.
    let edited = format!("{lib}use store::made as anew;\nfn more(item: Item) -> Item {{\n    Item(anew().0 + item.0)\n}}\n");
    project.open("lib.rs", &edited);
    assert_eq!(count(references(&mut project, &edited, "pub struct |Record")), [expected[0] + 3, expected[1], expected[2]]);
    assert_eq!(count(references(&mut project, &edited, "pub fn |made")), [6, 4, 2]);
}
