/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A source file as an export reads it: positions the index gives in characters are written in UTF-8 bytes, and the
//! syntax tree says what the index does not (the range of a whole item, the imports).

use ridx_syntax::{SyntaxKind as K, SyntaxTree};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// 0-based start line and byte, end line and byte.
pub(super) type Place = (u32, u32, u32, u32);

pub(super) struct Source {
    pub text: String,
    lines: Vec<usize>,
}

impl Source {
    pub fn new(text: String) -> Self {
        let lines = std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i + 1)).collect();
        Self { text, lines }
    }

    /// Start of a compiler line, excluding a leading byte order mark.
    pub(super) fn line_start(&self, line: u32) -> Option<usize> {
        let start = *self.lines.get(line.checked_sub(1)? as usize)?;
        Some(if line == 1 && self.text.starts_with('\u{feff}') { start + 3 } else { start })
    }

    /// The byte offset of the 1-based line and character column the compiler gives.
    fn offset(&self, line: u32, col: u32) -> Option<usize> {
        let start = self.line_start(line)?;
        let end = self.lines.get(line as usize).copied().unwrap_or(self.text.len());
        let row = &self.text[start..end];
        let chars = col.checked_sub(1)? as usize;
        row.char_indices().map(|(i, _)| i).chain([row.len()]).nth(chars).map(|i| start + i)
    }

    /// The bytes of a span of the index, on one line.
    pub fn range(&self, line: u32, col: u32, end_line: u32, end_col: u32) -> Option<Range<usize>> {
        let (a, b) = (self.offset(line, col)?, self.offset(end_line, end_col)?);
        (line == end_line && a < b).then_some(a..b)
    }

    /// The identifier that starts at a position of the index.
    pub fn name_at(&self, line: u32, col: u32) -> Option<Range<usize>> {
        let start = self.offset(line, col)?;
        let rest = &self.text[start..];
        let raw = if rest.starts_with("r#") { 2 } else { 0 };
        let len = rest[raw..].find(|c| !ridx_syntax::is_ident_continue_char(c)).unwrap_or(rest.len() - raw);
        (len > 0).then(|| start..start + raw + len)
    }

    pub fn place(&self, r: &Range<usize>) -> Place {
        let at = |b: usize| {
            let line = self.lines.partition_point(|&s| s <= b) - 1;
            (line as u32, (b - self.lines[line]) as u32)
        };
        let (a, b) = (at(r.start), at(r.end));
        (a.0, a.1, b.0, b.1)
    }

    /// Whether a macro call (`shapes::make!`) or an attribute starts at a position of the index.
    pub fn is_macro_at(&self, line: u32, col: u32) -> bool {
        let rest = self.offset(line, col).map_or("", |at| &self.text[at..]);
        rest.starts_with('#') || rest.trim_start_matches(|c| c == ':' || ridx_syntax::is_ident_continue_char(c)).starts_with('!')
    }

    /// Adds what the imports of the file rename: `use a::b as c;` gives `c` for `b`, `use a::{self as c};` for `a`.
    pub fn renames(&self, out: &mut HashMap<String, HashSet<String>>) {
        if !self.text.contains("as") {
            return;
        }
        let tree = ridx_syntax::parse(&self.text);
        for node in tree.descendants(tree.root()).filter(|&n| tree.kind(n) == K::Use) {
            let words: Vec<&str> = tree.tokens_of(node).iter().filter(|t| !t.is_trivia()).map(|t| t.text(&self.text)).collect();
            for i in (1..words.len().saturating_sub(1)).filter(|&i| words[i] == "as" && words[i + 1] != "_") {
                let bare = |s: &str| s.strip_prefix("r#").unwrap_or(s).to_string();
                let of = if words[i - 1] == "self" { group_owner(&words[..i - 1]) } else { Some(words[i - 1]) };
                out.entry(bare(words[i + 1])).or_default().extend(of.map(bare));
            }
        }
    }
}

/// The name before the `{` that is open at the end of `words`: what `self` stands for there.
fn group_owner<'t>(words: &[&'t str]) -> Option<&'t str> {
    let mut closed = 0;
    for (i, w) in words.iter().enumerate().rev() {
        match *w {
            "}" => closed += 1,
            "{" if closed == 0 => return words[..i].iter().rfind(|w| w.chars().all(ridx_syntax::is_ident_continue_char)).copied(),
            "{" => closed -= 1,
            _ => {}
        }
    }
    None
}

/// What the syntax tree of a file adds to the index.
pub(super) struct Shape<'s> {
    tree: SyntaxTree<'s>,
    imports: Vec<Range<usize>>,
}

impl<'s> Shape<'s> {
    pub fn new(source: &'s Source) -> Self {
        let tree = ridx_syntax::parse(&source.text);
        let imports = tree.descendants(tree.root()).filter(|&n| tree.kind(n) == K::Use).map(|n| tree.range(n)).collect();
        Self { tree, imports }
    }

    /// The whole item the name at `at` declares (not of a variant or a field, which are no nodes). For an item a macro makes and names by its argument
    /// (`unit_fn!(metre, "m")`) that is the macro's call.
    pub fn item(&self, at: usize) -> Option<Range<usize>> {
        let node = self.tree.covering(at);
        let is_item = |&n: &ridx_syntax::NodeId| {
            matches!(self.tree.kind(n), K::Fn | K::Struct | K::Enum | K::Union | K::Trait | K::TypeAlias | K::Const | K::Static | K::Module | K::MacroRules | K::MacroCall)
        };
        std::iter::once(node).chain(self.tree.ancestors(node)).find(is_item).map(|n| self.tree.range(n))
    }

    pub fn is_import(&self, at: usize) -> bool {
        self.imports.iter().any(|r| r.contains(&at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_characters_become_bytes() {
        let s = Source::new("\u{feff}fn é() {}\r\nlet ж = r#type;\n".into());
        let name = s.name_at(1, 4).unwrap();
        assert_eq!((&s.text[name.clone()], s.place(&name)), ("é", (0, 6, 0, 8)));
        let raw = s.name_at(2, 9).unwrap();
        assert_eq!((&s.text[raw.clone()], s.place(&raw)), ("r#type", (1, 9, 1, 15)));
        assert_eq!(s.range(2, 5, 2, 6).map(|r| s.text[r].to_string()).as_deref(), Some("ж"));
        let marked = Source::new("fn e\u{301}x() {}".into());
        assert_eq!(marked.name_at(1, 4), Some(3..7), "a combining mark is part of the name");
        assert!(s.range(9, 1, 9, 2).is_none() && s.range(1, 90, 1, 91).is_none() && s.range(1, 1, 2, 1).is_none());
    }

    #[test]
    fn test_macros_at_a_place() {
        let s = Source::new("#[pair]\nshapes::make!(Side);\nstruct Pair(pub u8, Side);\n".into());
        assert!(s.is_macro_at(1, 1) && s.is_macro_at(2, 1) && s.is_macro_at(2, 9));
        assert!(!s.is_macro_at(3, 13) && !s.is_macro_at(3, 21) && !s.is_macro_at(9, 1));
    }

    #[test]
    fn test_imports_renames_and_whole_items() {
        let s = Source::new("use a::{b as c, d::{e as _, r#f as g}, h::{i::{j}, self as\n k}};\nmake!(\n    name,\n);\npub fn h() { let x = 1u8 as u32; }\n".into());
        let mut renames = HashMap::new();
        s.renames(&mut renames);
        let mut got: Vec<_> = renames.iter().map(|(k, v)| (k.as_str(), v.iter().map(String::as_str).collect::<Vec<_>>())).collect();
        got.sort();
        assert_eq!(got, [("c", vec!["b"]), ("g", vec!["f"]), ("k", vec!["h"])]);
        let shape = Shape::new(&s);
        assert!(shape.is_import(8) && !shape.is_import(s.text.find("name").unwrap()));
        let whole = |name: &str| shape.item(s.text.find(name).unwrap()).map(|r| s.place(&r)).unwrap();
        assert_eq!((whole("name").0, whole("name").2), (2, 4), "the call that makes it");
        assert_eq!(whole("h()"), (5, 0, 5, 34));
    }
}
