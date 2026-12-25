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
use super::prepare_rename::utf16_to_char_col_in_line;
use ridx_format::raw_names;
use serde_json::{json, Value};
use std::ops::Range;

/// The name behind `as`, when it is that of the item once more, whose own name `name` ends at the byte `end` of `text`.
pub(super) fn named_again(text: &str, end: usize, name: &str) -> Option<Range<usize>> {
    let behind = without_trivia(&text[end..]).strip_prefix("as").filter(|behind| behind.starts_with(|next: char| next.is_whitespace() || next == '/'))?;
    let start = text.len() - without_trivia(behind).len();
    let word = raw_names::token_at(text, start).filter(|word| word.start == start && raw_names::is_token_of(&text[word.clone()], name))?;
    // `<Made as Made>` can be a type and a trait.
    given_again(text, &word).is_some().then_some(word)
}

/// `text` from its first word on.
fn without_trivia(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        text = match text {
            _ if text.starts_with("//") => text.split_once('\n').map_or("", |(_, rest)| rest),
            _ if text.starts_with("/*") => behind_comment(text),
            _ => return text,
        };
    }
}

/// What follows the block comment that `text` starts with. Others can be in it.
fn behind_comment(text: &str) -> &str {
    let (mut depth, mut at) = (0, 0);
    while let Some(next) = text.as_bytes().get(at..at + 2) {
        match next {
            b"/*" => (depth, at) = (depth + 1, at + 2),
            b"*/" => (depth, at) = (depth - 1, at + 2),
            _ => at += 1,
        }
        if depth == 0 {
            return &text[at..];
        }
    }
    ""
}

/// The name of the item in front, when a `use` gives it its own name again at `word`.
fn given_again(text: &str, word: &Range<usize>) -> Option<Range<usize>> {
    let of_text = Text { file: String::new(), text: text.to_string() };
    let parsed = Parsed::new(&of_text);
    let import = parsed.imports.iter().find(|import| import.leaf.alias.as_ref() == Some(word))?;
    import.leaf.path.last().filter(|item| of_text.plain(item) == of_text.plain(word)).cloned()
}

/// The question `msg` about the item in front, when the one asked about in `text` is such a name behind `as`. With the range of that name.
pub(super) fn about_item(msg: &Value, text: &str) -> Option<(Value, Value)> {
    let position = &msg["params"]["position"];
    let line = position["line"].as_u64()? as usize;
    let start = std::iter::once(0).chain(text.match_indices('\n').map(|(end, _)| end + 1)).nth(line)?;
    let of_line = text[start..].lines().next().unwrap_or_default();
    let col = utf16_to_char_col_in_line(of_line, position["character"].as_u64()? as u32);
    let byte = of_line.char_indices().nth(col as usize - 1).map_or(of_line.len(), |(byte, _)| byte);
    let word = raw_names::token_at(text, start + byte)?;
    let item = given_again(text, &word)?;
    let mut msg = msg.clone();
    msg["params"]["position"] = position_of(text, item.start);
    Some((msg, range_of(text, &word)))
}

pub(in crate::lsp) fn range_of(text: &str, word: &Range<usize>) -> Value {
    json!({ "start": position_of(text, word.start), "end": position_of(text, word.end) })
}

fn position_of(text: &str, byte: usize) -> Value {
    let start = text[..byte].rfind('\n').map_or(0, |end| end + 1);
    json!({ "line": text[..byte].matches('\n').count(), "character": text[start..byte].encode_utf16().count() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_name_behind_as_is_that_of_the_item() {
        let text = "use store::{r#made as made, other as another, sold /* as\n /* вот */ */ as // once more\n sold};\nfn f() { <made as made>::of() }\n";
        let again = |before: &str, name: &str| named_again(text, text.find(before).unwrap() + before.len(), name).map(|word| word.start);
        assert_eq!(again("{r#made", "made"), text.find("made, other"));
        assert_eq!(again(", other", "other"), None);
        assert_eq!(again(", sold", "sold"), text.find("sold}"));
        assert_eq!(again("<made", "made"), None, "a trait");
        let asked = |line: u32, character: u32| about_item(&json!({ "params": { "position": { "line": line, "character": character } } }), text);
        let (msg, range) = asked(0, 24).unwrap();
        assert_eq!(msg["params"]["position"], json!({ "line": 0, "character": 12 }));
        assert_eq!(range, json!({ "start": { "line": 0, "character": 22 }, "end": { "line": 0, "character": 26 } }));
        assert_eq!(asked(2, 3).unwrap().0["params"]["position"], json!({ "line": 0, "character": 46 }));
        assert!(asked(0, 13).is_none() && asked(0, 40).is_none() && asked(3, 20).is_none());
    }
}
