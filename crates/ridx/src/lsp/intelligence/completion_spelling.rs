/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names of a completion list. An item called `r#type` is offered as `type`, as rust-analyzer shows it, and
//! accepting it writes `r#type`; one called `gen` is written `r#gen` in a file of edition 2024, where that is the only
//! way to name it. A name typed with its `r#` (`r#ty`) is replaced with it.

use super::completion_keywords::KEYWORD_KIND;
use crate::lsp::editing::cargo_meta::edition_year;
use crate::lsp::editing::spelling::spelled;
use ridx_format::raw_names;
use ridx_syntax::sema_fn::norm_ident;
use serde_json::{json, Value};
use std::path::Path;

/// LSP `CompletionItemKind.Snippet`.
const SNIPPET_KIND: u64 = 15;

fn is_text(item: &Value) -> bool {
    matches!(item["kind"].as_u64(), Some(KEYWORD_KIND | SNIPPET_KIND))
}

/// Offers each item by its name without `r#`, with what a file at `file` writes for it as its `insertText` where that is
/// something else. `after_raw`: a `r#` is typed before the cursor, which no keyword or snippet can follow.
pub(super) fn name_items(items: &mut Vec<Value>, file: &Path, after_raw: bool) {
    let mut edition = None;
    items.retain(|item| !after_raw || !is_text(item));
    for item in items.iter_mut().filter(|item| !is_text(item)) {
        // `iter().r#type`, inserted as it is; `r#type(as Kind)` inserts its name.
        let text = item["insertText"].as_str().or(item["label"].as_str()).unwrap_or_default().to_string();
        let name = text.rsplit('.').next().unwrap_or(&text);
        let written = raw_names::printed(name, || *edition.get_or_insert_with(|| edition_year(file)));
        if written != name || name.starts_with("r#") {
            item["insertText"] = json!(format!("{}{written}", &text[..text.len() - name.len()]));
        }
        for key in ["label", "filterText"] {
            if let Some(shown) = item[key].as_str().filter(|shown| shown.contains("r#")) {
                item[key] = json!(shown.replace("r#", ""));
            }
        }
    }
}

/// Spells the names in what else accepting an item writes: the arguments of its call and its `use`.
pub(super) fn spell_edits(items: &mut [Value], file: &Path) {
    let mut edition = None;
    let mut spell = |text: &mut Value| {
        let written = text.as_str().map(|code| spelled(code, || *edition.get_or_insert_with(|| edition_year(file))).into_owned());
        if let Some(written) = written.filter(|written| Some(written.as_str()) != text.as_str()) {
            *text = json!(written);
        }
    };
    for item in items.iter_mut().filter(|item| !is_text(item)) {
        for path in ["/textEdit/newText", "/data/imports/0/full_import_path", "/data/imports/0/imported_name"] {
            if let Some(text) = item.pointer_mut(path) {
                spell(text);
            }
        }
        if let Some(note) = item.pointer_mut("/labelDetails/detail").filter(|note| note.as_str().is_some_and(|note| note.starts_with("(use "))) {
            spell(note);
        }
        for edit in item.get_mut("additionalTextEdits").and_then(Value::as_array_mut).into_iter().flatten() {
            spell(&mut edit["newText"]);
        }
    }
}

/// Whether the name `name` of the index starts with what is typed of a name, without its `r#`.
pub(super) fn starts_with(name: &str, typed: &str) -> bool {
    norm_ident(name).starts_with(typed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of a package of `edition`, with the directory it lives in.
    fn file_of(edition: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), format!("[package]\nname = \"spelled\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n")).unwrap();
        let file = dir.path().join("src/lib.rs");
        std::fs::write(&file, "").unwrap();
        (dir, file)
    }

    #[test]
    fn test_an_item_is_offered_plain_and_written_for_the_edition() {
        let list = || {
            vec![
                json!({ "label": "r#type", "kind": 5 }),
                json!({ "label": "gen", "kind": 2 }),
                json!({ "label": "made", "kind": 2 }),
                json!({ "label": "r#match(as Go)", "kind": 2, "insertText": "r#match", "filterText": "r#match" }),
                json!({ "label": "iter().gen", "kind": 2, "insertText": "iter().gen", "filterText": "gen" }),
                json!({ "label": "try", "kind": 14, "insertText": "try $0" }),
                json!({ "label": "ref", "kind": 15 }),
            ]
        };
        let shown = |items: &[Value]| items.iter().map(|i| format!("{} {} {}", i["label"], i["insertText"], i["filterText"]).replace('"', "")).collect::<Vec<_>>();
        let (_new, new) = file_of("2024");
        let mut items = list();
        name_items(&mut items, &new, false);
        let named = ["type r#type null", "gen r#gen null", "made null null", "match(as Go) r#match match", "iter().gen iter().r#gen gen"];
        assert_eq!(shown(&items)[..5], named);
        assert_eq!(items[5..], list()[5..], "keywords and snippets");
        let mut items = list();
        name_items(&mut items, &new, true);
        assert_eq!(shown(&items), named, "after `r#`");
        let (_old, old) = file_of("2021");
        let mut items = list();
        name_items(&mut items, &old, false);
        assert_eq!(shown(&items)[..5], ["type r#type null", "gen null null", "made null null", "match(as Go) r#match match", "iter().gen iter().gen gen"]);
    }

    #[test]
    fn test_the_edits_of_an_item_are_written_for_the_edition() {
        let (_dir, file) = file_of("2024");
        let item = |path: &str, name: &str, call: &str| {
            json!({ "label": "gen", "kind": 3, "textEdit": { "newText": call }, "labelDetails": { "detail": format!("(use {path})") },
                "additionalTextEdits": [{ "newText": format!("use {path};\n") }], "data": { "imports": [{ "full_import_path": path, "imported_name": name }] } })
        };
        let mut items = vec![item("old::gen", "gen", "r#gen(${1:gen})$0"), json!({ "label": "async", "kind": 14, "textEdit": { "newText": "async" } })];
        spell_edits(&mut items, &file);
        assert_eq!(items, [item("old::r#gen", "r#gen", "r#gen(${1:r#gen})$0"), json!({ "label": "async", "kind": 14, "textEdit": { "newText": "async" } })]);
    }
}
