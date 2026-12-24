/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where a document has a name.

use ridx_format::raw_names::is_token_of;

/// The line and the columns (from 1, in characters) where each identifier of `text` starts and ends that is the name `target_name`. What
/// stands in comments and literals is none.
pub fn find_document_matching_identifiers(text: &str, target_name: &str) -> Vec<(u32, u32, u32)> {
    let mut found = Vec::new();
    let (mut line, mut line_start) = (1, 0);
    for token in ridx_syntax::lex(text) {
        let range = token.range();
        if is_token_of(&text[range.clone()], target_name) {
            let col = |at: usize| text[line_start..at].chars().count() as u32 + 1;
            found.push((line, col(range.start), col(range.end)));
        }
        for (at, _) in text[range.clone()].match_indices('\n') {
            line += 1;
            line_start = range.start + at + 1;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::find_document_matching_identifiers;

    #[test]
    fn a_name_is_found_behind_every_kind_of_literal_and_comment() {
        let text = "let a = \"one \\\n    a\";\n/* a /* a\n */ a */ a; // a\nlet r = r##\"a \"#\n a\"##; f('a', b'\\'', '\"', &'a a);\nlet é = a + r#a;\n";
        assert_eq!(find_document_matching_identifiers(text, "a"), [(1, 5, 6), (4, 10, 11), (6, 31, 32), (7, 9, 10), (7, 13, 16)]);
        assert_eq!(find_document_matching_identifiers("fn r#type(r#type: u8) { r#type }", "r#type"), [(1, 4, 10), (1, 11, 17), (1, 25, 31)]);
        assert!(find_document_matching_identifiers("a.type_ = 1;", "type").is_empty());
    }
}
