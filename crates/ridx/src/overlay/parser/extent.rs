/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where the parts of a text end that the overlay parser reads: a block, an expression, the header of a loop, a condition or a `match`.

use super::{is_rust_ident_continue, skip_string_or_char_literal};

/// Skips whitespace and comments from `pos`.
pub(super) fn skip_trivia(text: &str, pos: &mut usize) {
    let b = text.as_bytes();
    loop {
        while *pos < b.len() && b[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if text[*pos..].starts_with("//") {
            *pos = text[*pos..].find('\n').map_or(b.len(), |i| *pos + i);
        } else if text[*pos..].starts_with("/*") {
            *pos = text[*pos + 2..].find("*/").map_or(b.len(), |i| *pos + 4 + i);
        } else {
            return;
        }
    }
}

/// Walks the code of `text` from `from` (comments and literals skipped) and returns the first position `at(pos, depth)`
/// accepts, `depth` being the bracket depth there; `None` once a closing bracket leaves depth 0 or the text ends.
pub(super) fn find_code(text: &str, from: usize, mut at: impl FnMut(usize, usize) -> bool) -> Option<usize> {
    let b = text.as_bytes();
    let (mut pos, mut depth) = (from, 0usize);
    while pos < b.len() {
        let before = pos;
        skip_trivia(text, &mut pos);
        if pos != before {
            continue;
        }
        if skip_string_or_char_literal(text, &mut pos) {
            continue;
        }
        if at(pos, depth) {
            return Some(pos);
        }
        match b[pos] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' if depth == 0 => return None,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        pos += text[pos..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// The parentheses around the parameters of a function whose name ends at `from`. They are behind the generic ones, which can have some, too:
/// `<F: Fn(u8) -> u8>`.
pub(super) fn param_list(text: &str, from: usize) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let mut angles = 0;
    let open = find_code(text, from, |p, depth| {
        angles += i32::from(depth == 0 && b[p] == b'<') - i32::from(depth == 0 && b[p] == b'>' && b[p - 1] != b'-');
        depth == 0 && angles <= 0 && matches!(b[p], b'(' | b'{' | b';')
    });
    let open = open.filter(|&p| b[p] == b'(')?;
    Some((open, find_code(text, open + 1, |p, depth| depth == 0 && b[p] == b')')?))
}

/// The byte behind the attributes at `from`: `#[cfg(unix)] file: &File`.
pub(super) fn behind_attributes(text: &str, from: usize) -> usize {
    let mut pos = from;
    loop {
        skip_trivia(text, &mut pos);
        let end = text[pos..].starts_with("#[").then(|| find_code(text, pos + 2, |p, depth| depth == 0 && text.as_bytes()[p] == b']')).flatten();
        match end {
            Some(end) => pos = end + 1,
            None => return pos,
        }
    }
}

/// The byte after the `}` closing the block opened at `open`.
pub(super) fn block_end(text: &str, open: usize) -> usize {
    let b = text.as_bytes();
    find_code(text, open + 1, |p, d| d == 0 && b[p] == b'}').map_or(text.len(), |p| p + 1)
}

/// Where the expression starting at `from` ends: its `,` or `;`, or the bracket closing around it.
pub(super) fn expr_end(text: &str, from: usize) -> usize {
    let b = text.as_bytes();
    find_code(text, from, |p, d| d == 0 && matches!(b[p], b',' | b';' | b')' | b']' | b'}')).unwrap_or(text.len())
}

/// The first `{` at depth 0 from `from`, unless a `;` comes first.
pub(super) fn body_brace(text: &str, from: usize) -> Option<usize> {
    let b = text.as_bytes();
    find_code(text, from, |p, d| d == 0 && matches!(b[p], b'{' | b';')).filter(|&p| b[p] == b'{')
}

/// The `{` opening the body after a header expression from `from` (`for x in EXPR {`, `if let P = EXPR {`, `match EXPR {`). A block that is
/// part of the expression is one that a keyword in it takes (`unsafe { xs }`, `if c { a } else { b }`), or stands where a value starts
/// (`{ compute() }`, `&{ a }`): the body comes behind a value.
pub(super) fn header_body_brace(text: &str, from: usize) -> Option<usize> {
    let b = text.as_bytes();
    // The blocks that keywords are still to take, whether a value starts here, and the brackets of generic arguments that are open.
    let (mut taken, mut is_start, mut angles, mut pos) = (0usize, true, 0usize, from);
    while pos < b.len() {
        let before = pos;
        skip_trivia(text, &mut pos);
        if pos != before {
            continue;
        }
        if skip_string_or_char_literal(text, &mut pos) {
            is_start = false;
            continue;
        }
        let c = text[pos..].chars().next()?;
        match c {
            '{' if taken > 0 || is_start => {
                pos = block_end(text, pos);
                (taken, is_start) = (taken.saturating_sub(1), false);
            }
            '{' => return Some(pos),
            '(' | '[' => {
                pos = find_code(text, pos + 1, |p, d| d == 0 && matches!(b[p], b')' | b']' | b'}'))? + 1;
                is_start = false;
            }
            ')' | ']' | '}' | ';' => return None,
            _ if is_rust_ident_continue(c) || text[pos..].starts_with("r#") => {
                let is_raw = text[pos..].starts_with("r#");
                let start = if is_raw { pos + 2 } else { pos };
                pos = start + text[start..].find(|c: char| !is_rust_ident_continue(c)).unwrap_or(text.len() - start);
                let word = if is_raw { "" } else { &text[start..pos] };
                let mut next = pos;
                skip_trivia(text, &mut next);
                let is_block = matches!(word, "if" | "match" | "loop" | "while" | "for" | "unsafe" | "async" | "const") || word == "else" && !word_at(text, next, "if");
                taken += usize::from(is_block);
                is_start = is_block || matches!(word, "as" | "break" | "else" | "in" | "let" | "move" | "mut" | "return");
            }
            '?' => (pos, is_start) = (pos + 1, false),
            // `None::<u8>` and `<A as B>::C` are values, and `a < b` compares two.
            '<' => {
                angles += usize::from(is_start || !text[..pos].ends_with(char::is_whitespace));
                (pos, is_start) = (pos + 1, true);
            }
            '>' => (pos, is_start, angles) = (pos + 1, angles == 0, angles.saturating_sub(1)),
            // `for i in 0.. {`
            '.' if text[pos..].starts_with("..") && !text[pos..].starts_with("..=") => (pos, is_start) = (pos + 2, false),
            _ => (pos, is_start) = (pos + c.len_utf8(), true),
        }
    }
    None
}

/// Where a match arm whose expression starts at `body` ends: after the `}` closing a block-like expression (`{ … }`,
/// `if … { } else { }`, `match … { }`, loops, `unsafe { }`), which needs no comma; else at its `,` or the match's `}`.
pub(super) fn arm_end(text: &str, body: usize) -> usize {
    let b = text.as_bytes();
    let rest = &text[body..];
    let block_like = rest.starts_with('{') || ["if", "match", "loop", "for", "while", "unsafe", "async"].iter().any(|w| word_at(text, body, w)) || rest.starts_with('\'');
    if !block_like {
        return expr_end(text, body);
    }
    let mut closed_block = false;
    let hit = find_code(text, body, |p, d| {
        if d == 0 && matches!(b[p], b',' | b'}') {
            return true; // `,` ends the arm; a `}` at depth 0 is the match's own
        }
        if b[p] != b'}' || d != 1 {
            return false;
        }
        let mut next = p + 1;
        skip_trivia(text, &mut next);
        closed_block = !(word_at(text, next, "else") || text[next..].starts_with(['.', '?']) || continues_expression(&text[next..]));
        closed_block
    });
    match hit {
        Some(p) if closed_block => p + 1,
        Some(p) => p,
        None => text.len(),
    }
}

/// Whether `rest` (after a block) goes on with a binary operator, so the block is an operand: `&&`, `||`, a
/// comparison, arithmetic, `as`. A `-`, `&`, `*` or `|` alone may start the next statement or pattern instead.
fn continues_expression(rest: &str) -> bool {
    ["&&", "||", "==", "!=", "<=", ">=", "<", ">", "+", "/", "%", "^", "as "].iter().any(|op| rest.starts_with(op)) && !rest.starts_with("=>")
}

/// Whether `word` stands as a whole word at `p`.
pub(super) fn word_at(text: &str, p: usize, word: &str) -> bool {
    text[p..].starts_with(word) && !text[..p].chars().next_back().is_some_and(is_rust_ident_continue) && !text[p + word.len()..].chars().next().is_some_and(is_rust_ident_continue)
}
