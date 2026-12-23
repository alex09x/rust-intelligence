/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! rust-analyzer's `Add explicit type`: on `let name = …` with no annotation, writes the type the inlay hint shows
//! (`let rule: Flat = Flat(10);`), whole. Offered only where the written type surely names the same thing: every name in
//! it is a primitive, a prelude type, or declared or imported at the file's own level, and stands for the item that is in
//! the type; default type parameters are left out as rust-analyzer leaves them (`HashSet<String>`, not
//! `HashSet<String, RandomState>`).

use crate::live::NameTarget;
use crate::lsp::intelligence::inlay::{binding_type_complete, type_label};
use crate::lsp::navigation::live_db_for;
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, ResolvedDefinition, WorkspaceIndex};
use serde_json::{json, Value};

const PRIMITIVES: &[&str] = &["bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32", "f64", "Self"];
const PRELUDE: &[&str] = &["String", "Vec", "Option", "Result", "Box", "Some", "None", "Ok", "Err"];

/// The `Add explicit type` action at the cursor of an empty `range` on a `let` without a type, with its edit.
pub fn explicit_type_action(doc: &str, uri: &str, range: &Value, doc_version: Option<i32>, ws: &WorkspaceIndex, ov: &OverlayManager) -> Option<Value> {
    if range["start"] != range["end"] {
        return None;
    }
    let (line0, col) = (range["start"]["line"].as_u64()? as u32, range["start"]["character"].as_u64()? as usize);
    let line = doc.lines().nth(line0 as usize)?;
    let name_end = untyped_let_name_end(line)?;
    if col > name_end || !line.is_char_boundary(name_end) || !line[..name_end].is_ascii() {
        return None;
    }
    let msg = json!({ "params": { "textDocument": { "uri": uri }, "range": { "start": { "line": line0, "character": 0 }, "end": { "line": line0 + 1, "character": 0 } } } });
    let hints = crate::lsp::intelligence::hints::handle_inlay_hint(&msg, Some(ws), ov).ok()?;
    if !hints.as_array()?.iter().any(|h| h["kind"] == 1 && h["position"]["line"] == line0 && h["position"]["character"] == name_end as u64) {
        return None;
    }
    let file = crate::lsp::protocol::uri_to_path(uri);
    let name_start = raw_names::typed_start(&line[..name_end]);
    let complete = binding_type_complete(ws, ov, &file, line0 + 1, name_start as u32 + 1)?;
    let ty = type_label::full_type(&complete)?;
    let at = doc.split_inclusive('\n').take(line0 as usize).map(str::len).sum::<usize>() + name_end;
    if !nameable(&ty, doc, line0 as usize) || !names_the_items(&ty, &complete, ws, ov, (&file, at)) {
        return None;
    }
    let edit = json!({ "range": { "start": { "line": line0, "character": name_end }, "end": { "line": line0, "character": name_end } }, "newText": format!(": {ty}") });
    let mut changes = serde_json::Map::new();
    changes.insert(uri.to_string(), json!([edit]));
    let workspace_edit = match doc_version {
        Some(v) => json!({ "documentChanges": [{ "textDocument": { "uri": uri, "version": v }, "edits": [edit] }] }),
        None => json!({ "changes": changes }),
    };
    Some(json!({ "title": "Add explicit type", "kind": "refactor.rewrite", "edit": workspace_edit }))
}

/// The type `Add explicit type` would write for the `let` whose name is at byte `offset` of `doc`.
pub(crate) fn let_type_at(doc: &str, uri: &str, offset: usize, ws: &WorkspaceIndex, ov: &OverlayManager) -> Option<String> {
    let starts = super::action_parse::line_starts_of(doc);
    let (line, col) = super::action_parse::byte_to_utf16_pos(doc, &starts, offset);
    let range = json!({ "start": { "line": line, "character": col }, "end": { "line": line, "character": col } });
    let action = explicit_type_action(doc, uri, &range, None, ws, ov)?;
    action["edit"]["changes"][uri][0]["newText"].as_str()?.strip_prefix(": ").map(str::to_string)
}

/// The byte end of the name in `let [mut] name = …` when the binding has no type: `None` for a pattern, an annotation
/// or a `let` with no initializer.
fn untyped_let_name_end(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    let rest = line[indent..].strip_prefix("let ")?;
    let (skip, rest) = match rest.strip_prefix("mut ") {
        Some(r) => (4, r),
        None => (0, rest),
    };
    let name_len = raw_names::typed_at(rest, 0).end;
    if name_len == 0 || rest.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let after = rest[name_len..].trim_start();
    (after.starts_with('=') && !after.starts_with("==")).then_some(indent + 4 + skip + name_len)
}

/// Whether every name the type text `ty` uses is seen on line `line0` (0-based) of `doc`, so that writing it there
/// compiles: declared or imported at the file's own level, or imported in a block around the line.
fn nameable(ty: &str, doc: &str, line0: usize) -> bool {
    // `…` is the inlay hint's truncation of a long type: never text to write.
    if ty.is_empty() || ty.contains(['{', '?', '\'', '…']) || ty.contains("impl ") || ty.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == "_") {
        return false;
    }
    let mut words = ty.split(|c: char| !in_path(c)).filter(|w| !w.is_empty());
    words.all(|w| {
        let head = w.split("::").next().unwrap_or(w);
        if w.contains("::") {
            return matches!(head, "std" | "core" | "alloc" | "crate" | "Self");
        }
        w.starts_with(|c: char| c.is_ascii_digit()) // an array length
            || PRIMITIVES.contains(&w)
            || PRELUDE.contains(&w)
            || matches!(w, "dyn" | "mut" | "fn" | "const")
            || declared_or_imported(doc, w)
            || imported_around(doc, line0, w)
    })
}

/// Whether the names of `ty`, written after the name of a binding that ends at the byte `at` of `file`, stand there for the
/// items of the type, which `complete` has with their complete paths. Beside a `Config` of its own a file cannot write
/// `Config` for `config::Config`, nor `Result<String, VarError>` below `type Result<T> = …`.
fn names_the_items(ty: &str, complete: &str, ws: &WorkspaceIndex, ov: &OverlayManager, (file, at): (&str, usize)) -> bool {
    let written = format!(": {ty}");
    let names: Vec<(u32, Vec<&str>)> =
        words(&written).map(|(at, name)| (at as u32, words(complete).map(|(_, path)| path).filter(|p| p.ends_with(&format!("::{name}"))).collect())).collect();
    let places: Vec<u32> = names.iter().map(|&(at, _)| at).collect();
    let targets = live_db_for(ws).lock().unwrap_or_else(|e| e.into_inner()).name_targets_if_written(ws, file, at as u32, &written, &places, Some(ov));
    // What the resolution of names does not tell, the text of the file has told.
    let known = names.iter().zip(targets.unwrap_or_default()).filter_map(|((_, paths), target)| Some((paths, target?)));
    known.into_iter().all(|(paths, target)| paths.iter().all(|path| is_the_item(&target, path, ws)))
}

/// Whether `c` is part of a name or path of a type; the `#` is that of a `r#type`.
fn in_path(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | ':' | '#')
}

/// The names and paths of a type, each with its byte.
fn words(ty: &str) -> impl Iterator<Item = (usize, &str)> {
    ty.split(|c| !in_path(c)).map(move |word| (word.as_ptr() as usize - ty.as_ptr() as usize, word)).filter(|(_, word)| word.contains(|c: char| c != ':'))
}

/// Whether `target` is the item with the complete path `path`.
fn is_the_item(target: &NameTarget, path: &str, ws: &WorkspaceIndex) -> bool {
    let recorded = ws.find_definition_by_path(path);
    let Some(def) = target.indexed.and_then(|(idx, number)| ws.definition_by_number(idx, number)) else {
        return recorded.is_none(); // typed since the index was built, both of them
    };
    let place = |d: &ResolvedDefinition<'_>| (d.file.to_string(), d.start_line, d.start_col);
    let full = ws.full_path(&def);
    match recorded {
        Some(recorded) => full == path || place(&recorded) == place(&def),
        // The index has no item at a path through a private module of another crate: the crate decides.
        None => family_of(&full) == family_of(path),
    }
}

/// The crate a complete path starts with; the crates of the standard library are one, as each re-exports from the others.
fn family_of(path: &str) -> &str {
    match path.split("::").next().unwrap_or(path) {
        "core" | "alloc" => "std",
        krate => krate,
    }
}

/// Whether a `use` in a block enclosing line `line0` of `doc` (a `mod tests`, a function) brings `name` in: in Zed,
/// `HashSet` imported in `mod tests` got no `Add explicit type` on a `let` in a test there.
fn imported_around(doc: &str, line0: usize, name: &str) -> bool {
    let masked = crate::lsp::editing::action_parse::mask_comments_and_strings(doc);
    let b = masked.as_bytes();
    let at: usize = doc.split_inclusive('\n').take(line0).map(str::len).sum();
    // Whether the block opened at `open` is still open at byte `at`.
    let encloses = |open: usize| {
        let mut depth = 0usize;
        for (i, &c) in b.iter().enumerate().skip(open) {
            match c {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return i > at;
                    }
                }
                _ => {}
            }
        }
        true
    };
    let mut open_braces: Vec<usize> = Vec::new();
    let mut p = 0;
    while p < b.len() {
        match b[p] {
            b'{' => open_braces.push(p),
            b'}' => {
                open_braces.pop();
            }
            b'u' if b[p..].starts_with(b"use ") && raw_names::is_keyword_at(&masked, p, "use") => {
                if let Some(end) = masked[p..].find(';').map(|i| p + i) {
                    let in_scope = open_braces.last().is_some_and(|&open| open < at && encloses(open));
                    if in_scope && crate::lsp::intelligence::use_tree::use_leaves(&masked[p + 4..end]).iter().any(|l| l.name.as_deref() == Some(name)) {
                        return true;
                    }
                    p = end;
                }
            }
            _ => {}
        }
        p += 1;
    }
    false
}

/// Whether the file declares `name` (a struct, enum, union, trait or type alias) or imports it, at its own level: an
/// item starting at column 0, so neither a comment, a string nor an item of `mod tests` or of a function counts.
fn declared_or_imported(doc: &str, name: &str) -> bool {
    let declared = doc.lines().any(|line| {
        let item = ["pub(crate) ", "pub "].iter().find_map(|v| line.strip_prefix(v)).unwrap_or(line);
        let is_named = |rest: &str| raw_names::is_token_of(&rest[raw_names::typed_at(rest, 0)], name);
        ["struct ", "enum ", "union ", "trait ", "type "].iter().any(|kw| item.strip_prefix(kw).is_some_and(is_named))
    });
    declared || crate::lsp::intelligence::completion_import::name_imported(doc, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_untyped_let_names() {
        assert_eq!(untyped_let_name_end("    let rule = Flat(10);"), Some(12));
        assert_eq!(untyped_let_name_end("    let mut out = HashSet::new();"), Some(15));
        assert_eq!(untyped_let_name_end("    let rule: Flat = Flat(10);"), None, "already typed");
        assert_eq!(untyped_let_name_end("    let (a, b) = pair;"), None, "a pattern");
        assert_eq!(untyped_let_name_end("    let x;"), None, "no initializer");
        assert_eq!(["let r#gen = 1;", "let mut r#type = 1;", "let r = 1;"].map(untyped_let_name_end), [Some(9), Some(14), Some(5)]);
        assert_eq!(untyped_let_name_end("let r#type: u8 = 1;"), None);
    }

    #[test]
    fn test_nameable_types() {
        let doc = "use std::collections::HashSet;\nuse crate::pricing::Flat;\npub struct Cart;\n";
        assert!(nameable("Flat", doc, 0));
        assert!(nameable("HashSet<String>", doc, 0));
        assert!(nameable("Vec<(u8, &str)>", doc, 0));
        assert!(nameable("Option<Box<dyn std::error::Error>>", doc, 0));
        assert!(nameable("Cart", doc, 0));
        assert!(!nameable("HashMap<u8, u8>", doc, 0), "not imported");
        assert!(!nameable("impl Iterator<Item = u8>", doc, 0));
        assert!(!nameable("Vec<_>", doc, 0));
        assert!(!nameable("&'a str", doc, 0));
        assert!(!nameable("{closure}", doc, 0));
        assert!(!nameable("Result<Option<String>, …>", doc, 0), "a truncated hint");
        assert!(!nameable("(String, String, String, …)", doc, 0));
        assert!(nameable("[u8; 32]", doc, 0), "an array length");
        assert!(nameable("*const u8", doc, 0));
        assert!(nameable("Self::Item", doc, 0));
        let nested = "// struct Commented;\nconst S: &str = \"struct InString\";\nmod tests {\n    struct Inner;\n}\nfn f() {\n    struct Local;\n}\npub(crate) struct Top;\n";
        assert!(!nameable("Commented", nested, 0), "a comment declares nothing");
        assert!(!nameable("InString", nested, 0), "nor a string");
        assert!(!nameable("Inner", nested, 0), "an item of `mod tests` is not seen outside it");
        assert!(!nameable("Local", nested, 0), "nor an item of a function");
        assert!(nameable("Top", nested, 0));
        // The type is in the spelling of the index, the text in that of its edition.
        let raw = "use old::r#gen;\npub struct r#type;\nenum r#async {}\n";
        assert!(["gen", "r#type", "Vec<async>", "crate::r#type::Made"].iter().all(|ty| nameable(ty, raw, 0)) && !nameable("r#match", raw, 0));
        assert_eq!(words("Vec<r#type::Made, (gen, u8)>").collect::<Vec<_>>(), [(0, "Vec"), (4, "r#type::Made"), (19, "gen"), (24, "u8")]);
    }

    /// In Zed: `HashSet` imported in `mod tests` and a `let` in a test there got no `Add explicit type`.
    #[test]
    fn test_types_imported_in_a_block_around_the_line() {
        let doc = "pub struct Cart;\n#[cfg(test)]\nmod tests {\n    use std::collections::{HashMap, HashSet};\n    #[test]\n    fn t() {\n        use std::rc::Rc;\n        let tags = HashSet::<u8>::new();\n    }\n}\nfn outside() {\n    let x = 1;\n}\n";
        let at = |needle: &str| doc.lines().position(|l| l.contains(needle)).unwrap();
        assert!(nameable("HashSet<u8>", doc, at("let tags")), "the module's import");
        assert!(nameable("HashMap<u8, Rc<Cart>>", doc, at("let tags")), "and the function's own");
        assert!(!nameable("HashSet<u8>", doc, at("let x")), "not seen outside the module");
        assert!(!nameable("Rc<u8>", doc, at("let x")));
        let commented = "mod tests {\n    // use std::collections::HashSet;\n    fn t() {\n        let tags = 1;\n    }\n}\n";
        assert!(!nameable("HashSet<u8>", commented, 3), "a commented-out import brings nothing");
    }
}
