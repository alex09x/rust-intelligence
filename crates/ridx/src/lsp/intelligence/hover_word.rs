/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What stands at a place of a line, as far as its text tells: a name, a keyword, a literal or a comment.

use crate::overlay::DocumentOverlay;
use ridx_format::raw_names;

/// Whether the place on the line `line_text` is in a comment. Of what stands there only the links of a doc comment are
/// asked about (see `off_token`), and such a link names an item without its `r#`: `` [`crate::type::make`] ``.
pub(super) fn in_comment(overlay: Option<&DocumentOverlay>, line_text: &str, line: u32, col: u32) -> bool {
    match overlay {
        Some(o) => {
            let at = o.line_char_col_to_byte(line, col);
            o.opaque.iter().any(|&(start, end)| (start..end).contains(&at) && o.text[start..].starts_with('/'))
        }
        None => line_text.trim_start().starts_with("//"),
    }
}

/// Keywords whose hover is no name of the program (`self`, `Self`, `crate`, `super` name something and are not here).
pub(super) fn is_keyword(word: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "as", "async", "await", "break", "const", "continue", "dyn", "else", "enum", "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut",
        "pub", "ref", "return", "static", "struct", "trait", "type", "unsafe", "use", "where", "while",
    ];
    KEYWORDS.contains(&word)
}

/// The identifier at the 1-based character column `col` of `line`, a raw one with its `r#`: `r#type` is a name, not the
/// keyword.
pub(super) fn word_at(line: &str, col: u32) -> Option<&str> {
    let last = line.char_indices().next_back()?.0;
    let at = line.char_indices().nth(col.saturating_sub(1) as usize).map_or(last, |(at, _)| at);
    raw_names::token_at(line, at).filter(|name| at < name.end).map(|name| &line[name])
}

/// Whether the 1-based character column `col` of `line` is on a literal: a number, or inside a string or char literal.
pub(super) fn is_literal_at(line: &str, col: u32) -> bool {
    let chars: Vec<char> = line.chars().collect();
    let at = (col.saturating_sub(1) as usize).min(chars.len());
    let mut in_str = false;
    let mut k = 0;
    while k < at {
        match chars[k] {
            '\\' if in_str => k += 1,
            '"' => in_str = !in_str,
            '/' if !in_str && chars.get(k + 1) == Some(&'/') => return false,
            _ => {}
        }
        k += 1;
    }
    if in_str {
        // `{name}` inside a format string names a binding, as rust-analyzer resolves it.
        let open_brace = chars[..at].iter().rposition(|&c| c == '{' || c == '}' || c == '"').is_some_and(|i| chars[i] == '{');
        return !open_brace;
    }
    if chars.get(at) == Some(&'"') {
        return true;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut s = at;
    while s > 0 && is_word(chars[s - 1]) {
        s -= 1;
    }
    chars.get(s).is_some_and(|c| c.is_ascii_digit()) && chars.get(at).is_some_and(|&c| is_word(c))
}

#[cfg(test)]
mod literal_tests {
    #[test]
    fn test_keywords_and_raw_identifiers_under_the_cursor() {
        let line = "    let r#type = r#match + mut_count;";
        assert_eq!(super::word_at(line, 6), Some("let"));
        assert!(super::is_keyword("let"));
        // A raw identifier keeps its `r#`, from every place in it.
        assert_eq!([9, 10, 11, 12, 14].map(|col| super::word_at(line, col)), [Some("r#type"); 5]);
        assert_eq!([super::word_at(line, 15), super::word_at(line, 19), super::word_at(line, 22)], [None, Some("r#match"), Some("r#match")]);
        assert!(!super::is_keyword("r#type") && !super::is_keyword(super::word_at(line, 30).unwrap()), "`mut_count` is no `mut`");
    }

    #[test]
    fn test_literals_under_the_cursor() {
        let line = r#"    println!("{} {x}", s.len(), double(2), 0x1F, "a\"b");"#;
        let col = |needle: &str, k: usize| line.find(needle).unwrap() as u32 + 1 + k as u32;
        assert!(super::is_literal_at(line, col("2)", 0)), "a number");
        assert!(super::is_literal_at(line, col("0x1F", 2)), "a hex number");
        assert!(super::is_literal_at(line, col("{} ", 0)), "inside a format string");
        assert!(!super::is_literal_at(line, col("{x}", 1)), "an inline format argument names a binding");
        assert!(super::is_literal_at(line, col(r#"a\"b"#, 3)), "past an escaped quote");
        assert!(!super::is_literal_at(line, col("double", 2)));
        assert!(!super::is_literal_at(line, col("len", 1)));
    }
}
