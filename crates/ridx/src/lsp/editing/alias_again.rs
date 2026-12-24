/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `use made as made`: the name behind `as` is that of the item once more, and a rename of the item changes both.

use super::alias_names::{Parsed, Text};
use super::prepare_rename::{utf16_cols_on_line, utf16_to_char_col_in_line};
use ridx_format::raw_names;
use serde_json::{json, Value};

/// The columns of the name behind `as`, in characters from 1, when it is that of the item once more, whose own name ends in front of the
/// column `end` of the line `line`, from 1. `of_line` is the text of the line, and `text` that of the file.
pub(super) fn named_again(text: &str, line: u32, of_line: &str, end: u32, name: &str) -> Option<(u32, u32)> {
    let rest = &of_line[of_line.char_indices().nth(end as usize - 1)?.0..];
    let behind = rest.trim_start().strip_prefix("as").filter(|behind| behind.starts_with(char::is_whitespace))?.trim_start();
    let start = of_line.len() - behind.len();
    let word = raw_names::token_at(of_line, start).filter(|word| word.start == start && raw_names::is_token_of(&of_line[word.clone()], name))?;
    // `<Made as Made>` can be a type and a trait.
    let columns = raw_names::columns(of_line, &word);
    is_behind_as(text, line, columns.0).then_some(columns)
}

/// The question `msg` about the item in front, when the one asked about in `text` is such a name behind `as`. With the range of that name.
pub(super) fn about_item(msg: &Value, text: &str) -> Option<(Value, Value)> {
    let position = &msg["params"]["position"];
    let line = position["line"].as_u64()?;
    let of_line = text.lines().nth(line as usize)?;
    let col = utf16_to_char_col_in_line(of_line, position["character"].as_u64()? as u32);
    let word = raw_names::token_at(of_line, of_line.char_indices().nth(col as usize - 1).map_or(of_line.len(), |(byte, _)| byte))?;
    let before = of_line[..word.start].trim_end().strip_suffix("as").filter(|before| before.ends_with(char::is_whitespace))?.trim_end();
    let item = raw_names::token_at(before, before.len())?;
    let (start, end) = raw_names::columns(of_line, &word);
    if raw_names::of_token(&before[item.clone()]) != raw_names::of_token(&of_line[word]) || !is_behind_as(text, line as u32 + 1, start) {
        return None;
    }
    let characters = |(start, end): (u32, u32)| utf16_cols_on_line(of_line, start, end);
    let at = |character: u32| json!({ "line": line, "character": character });
    let mut msg = msg.clone();
    msg["params"]["position"] = at(characters(raw_names::columns(of_line, &item)).0);
    let (start, end) = characters((start, end));
    Some((msg, json!({ "start": at(start), "end": at(end) })))
}

/// Whether a `use` of `text` gives the name at a line and a column.
fn is_behind_as(text: &str, line: u32, col: u32) -> bool {
    let text = Text { file: String::new(), text: text.to_string() };
    let Some(byte) = text.byte_at(line, col) else { return false };
    Parsed::new(&text).imports.iter().any(|import| import.leaf.alias.as_ref().is_some_and(|alias| alias.start == byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_name_behind_as_is_that_of_the_item() {
        let text = "use store::{r#made as made, other as another};\nfn f() { <made as made>::of() }\n";
        let line = |number: usize| text.lines().nth(number - 1).unwrap();
        assert_eq!(named_again(text, 1, line(1), 19, "made"), Some((23, 27)));
        assert_eq!(named_again(text, 1, line(1), 34, "other"), None);
        assert_eq!(named_again(text, 2, line(2), 15, "made"), None, "a trait");
        let asked = |line: u32, character: u32| about_item(&json!({ "params": { "position": { "line": line, "character": character } } }), text);
        let (msg, range) = asked(0, 24).unwrap();
        assert_eq!(msg["params"]["position"], json!({ "line": 0, "character": 12 }));
        assert_eq!(range, json!({ "start": { "line": 0, "character": 22 }, "end": { "line": 0, "character": 26 } }));
        assert!(asked(0, 13).is_none() && asked(0, 40).is_none() && asked(1, 20).is_none());
    }
}
