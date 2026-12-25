/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which line an edited one was before, between two lines that did not change. A line that declares a name is the one that declared it,
//! wherever lines were added. The others are matched by the words they have in common, in their order.

use super::line_anchors::matched_lines;
use std::cmp::Ordering;

/// More pairs of lines than this are not compared: only the declarations between them are matched.
const MAX_PAIRS: usize = 10_000;
/// The least that two lines have in common when one became the other, of 1000.
const LEAST: u32 = 300;

/// The words of a line, without a comment behind its code.
fn words(line: &str) -> Vec<&str> {
    let is_comment = line.trim_start().starts_with("//");
    let code = if is_comment { line } else { line.split("//").next().unwrap_or(line) };
    let words = code.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|word| !word.is_empty());
    is_comment.then_some("//").into_iter().chain(words).collect()
}

/// What `line` declares, as `fn name`, or `name:` for a field.
fn declared(line: &str) -> Option<String> {
    let words = words(line);
    let is_modifier = |word: &&&str| matches!(**word, "pub" | "crate" | "super" | "self" | "in" | "unsafe" | "async" | "extern" | "C" | "default" | "mut" | "ref");
    let mut rest = words.iter().skip_while(is_modifier).peekable();
    let first = *rest.next()?;
    let is_function = first == "const" && rest.peek().is_some_and(|next| matches!(**next, "fn" | "unsafe" | "async" | "extern"));
    let kind = if is_function { *rest.find(|word| **word == "fn")? } else { first };
    match kind {
        "fn" | "struct" | "enum" | "union" | "trait" | "type" | "const" | "static" | "mod" | "macro_rules" | "let" => {
            let name = rest.find(|word| !matches!(**word, "mut" | "ref"))?;
            Some(format!("{kind} {name}"))
        }
        _ => {
            let behind = line.split_once(first)?.1.trim_start();
            (behind.starts_with(':') && !behind.starts_with("::")).then(|| format!("{first}:"))
        }
    }
}

/// The words of a line as numbers, in their order.
fn numbers(line: &str) -> Vec<u32> {
    let number = |word: &str| word.bytes().fold(0x811c_9dc5u32, |number, byte| (number ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    let mut numbers: Vec<u32> = words(line).into_iter().map(number).collect();
    numbers.sort_unstable();
    numbers
}

/// How much two lines have in common, of 1000.
fn likeness(a: &[u32], b: &[u32]) -> u32 {
    let (mut i, mut j, mut common) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
            Ordering::Equal => (i, j, common) = (i + 1, j + 1, common + 1),
        }
    }
    (2000 * common / (a.len() + b.len()).max(1)) as u32
}

/// The pairs of `b` and `l`, in order, that have the most in common.
fn most_alike(b: &[&str], l: &[&str]) -> Vec<(usize, usize)> {
    if b.is_empty() || l.is_empty() || b.len() * l.len() > MAX_PAIRS {
        return Vec::new();
    }
    let (b, l): (Vec<_>, Vec<_>) = (b.iter().map(|line| numbers(line)).collect(), l.iter().map(|line| numbers(line)).collect());
    // The most that the lines from `i` and `j` on have in common.
    let width = l.len() + 1;
    let mut best = vec![0u32; (b.len() + 1) * width];
    let mut like = vec![0u32; b.len() * width];
    for i in (0..b.len()).rev() {
        for j in (0..l.len()).rev() {
            let alike = likeness(&b[i], &l[j]);
            like[i * width + j] = if alike >= LEAST { alike } else { 0 };
            let both = like[i * width + j] + best[(i + 1) * width + j + 1];
            best[i * width + j] = both.max(best[(i + 1) * width + j]).max(best[i * width + j + 1]);
        }
    }
    let (mut pairs, mut i, mut j) = (Vec::new(), 0, 0);
    while i < b.len() && j < l.len() {
        let now = best[i * width + j];
        if like[i * width + j] > 0 && now == like[i * width + j] + best[(i + 1) * width + j + 1] {
            pairs.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if now == best[(i + 1) * width + j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// Pairs `(baseline index, live index)` of the lines of `b` and `l`, where all were edited, in increasing order: those of which one became
/// the other.
pub(crate) fn changed_lines(b: &[&str], l: &[&str]) -> Vec<(usize, usize)> {
    if b.is_empty() || l.is_empty() {
        return Vec::new();
    }
    // A line that declares nothing is like no other here.
    let keys = |lines: &[&str], side: char| lines.iter().enumerate().map(|(at, line)| declared(line).unwrap_or_else(|| format!("{side}{at}"))).collect::<Vec<_>>();
    let (b_keys, l_keys) = (keys(b, '<'), keys(l, '>'));
    let declarations = matched_lines(&Vec::from_iter(b_keys.iter().map(String::as_str)), &Vec::from_iter(l_keys.iter().map(String::as_str)));
    let (mut pairs, mut from) = (Vec::new(), (0, 0));
    for (i, j) in declarations.into_iter().chain([(b.len(), l.len())]) {
        pairs.extend(most_alike(&b[from.0..i], &l[from.1..j]).into_iter().map(|(x, y)| (from.0 + x, from.1 + y)));
        if i < b.len() {
            pairs.push((i, j));
        }
        from = (i + 1, j + 1);
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines of `before` in pairs with those that they became, by the numbers of both.
    fn pairs(before: &str, now: &str) -> String {
        let (b, l): (Vec<&str>, Vec<&str>) = (before.lines().collect(), now.lines().collect());
        changed_lines(&b, &l).into_iter().map(|(i, j)| format!("{i}-{j}")).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_line_is_known_by_what_it_declares() {
        for (line, expected) in [
            ("    pub(crate) const unsafe fn made(a: u8) {", Some("fn made")),
            ("pub const MADE: u8 = 1;", Some("const MADE")),
            ("static mut MADE: u8 = 1;", Some("static MADE")),
            ("macro_rules! made {", Some("macro_rules made")),
            ("let mut made = 1;", Some("let made")),
            ("    pub made: u8, // fn other", Some("made:")),
            ("    made: other::Made,", Some("made:")),
            ("made::other();", None),
            ("impl Made for u8 {", None),
            ("/// fn made", None),
            ("}", None),
        ] {
            assert_eq!(declared(line).as_deref(), expected, "{line}");
        }
    }

    #[test]
    fn the_line_that_one_became() {
        for (before, now, expected) in [
            // A comment above, and one behind.
            ("fn a() {", "/// Doc.\n/// More.\nfn a() { // c", "0-2"),
            ("    Left,", "    /// Doc.\n    Left, // about it, and more", "0-1"),
            // The one with this name, though another is as near and more alike.
            ("const A: usize = 1;", "const B: usize = 1;\nconst A: u32 = 2 + 3;", "0-1"),
            ("const A: usize = 1;\nconst B: usize = 1;", "const B: usize = 2;", "1-0"),
            // Written in several lines.
            ("fn a(b: u8) -> u8 {", "fn a(\n    b: u8,\n    c: u8,\n) -> u8 {", "0-0"),
            // By the words, in order.
            ("one(a);\ntwo(b);\nthree(c);", "zero(z);\none(a, 1);\nthree(c, 3);", "0-1 2-2"),
            ("one(a, b),\nsix(a),", "six(b, c),\none(a, b, c),", "0-1"),
            // Nothing in common.
            ("one(a);", "two(b);", ""),
            ("}", "})", ""),
            ("a", "", ""),
        ] {
            assert_eq!(pairs(before, now), expected, "{before}\n->\n{now}");
        }
    }

    #[test]
    fn many_lines_are_matched_by_their_declarations_alone() {
        let text = |change: &str| (0..300).map(|n| format!("fn f{n}() {{{change}\n    g({n}{change});\n")).collect::<String>();
        let (before, now) = (text(""), text(" "));
        assert_eq!(changed_lines(&before.lines().collect::<Vec<_>>(), &now.lines().collect::<Vec<_>>()).len(), 600);
        let calls = |change: &str| (0..300).map(|n| format!("g({n}{change});\n")).collect::<String>();
        assert_eq!(pairs(&calls(""), &calls(" ")), "");
    }
}
