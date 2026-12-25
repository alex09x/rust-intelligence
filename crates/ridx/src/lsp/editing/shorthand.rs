/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Names in the braces of a struct that stand for a field and for its value at once: `Config { size, ref depth }`. A rename of one of the
//! two writes both there. In the call of a macro, which is not parsed, the fields themselves are told here too.

use ridx_format::DefKind;
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, Token, TokenKind as T};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Debug, Default)]
pub(in crate::lsp) struct Shorthands {
    /// The byte of each such name of a text, and the one that its field starts at (`ref` of `ref depth`).
    all: HashMap<usize, usize>,
    /// The fields in macro calls: the byte of the name of each, and that of the struct.
    in_macros: HashMap<usize, usize>,
}

impl Shorthands {
    pub fn of(text: &str) -> Self {
        Self::of_tree(&ridx_syntax::parse(text))
    }

    pub fn of_tree(tree: &SyntaxTree<'_>) -> Self {
        let nodes = (0..tree.nodes.len() as u32).map(NodeId);
        let mut found = Self::default();
        for node in nodes {
            match tree.kind(node) {
                K::RecordExprField | K::RecordPatField => {
                    let first = tree.node(node).first as usize;
                    found.add(tree, first..tree.node(node).end as usize, None);
                }
                // What a macro takes is not parsed, nor what the body of one has. Those of a struct and an enum declare their fields.
                K::TokenTree if !is_of_item(tree, node) && !tree.ancestors(node).any(|above| tree.kind(above) == K::TokenTree) => found.add_in_macro(tree, node),
                _ => {}
            }
        }
        found
    }

    /// Adds the name of the field that the tokens `field` are, if they are no more than `ref mut name`. In a macro `of` is where the name of
    /// the struct starts.
    fn add(&mut self, tree: &SyntaxTree<'_>, field: Range<usize>, of: Option<usize>) {
        let tokens: Vec<&Token> = tree.tokens[field].iter().filter(|token| !token.is_trivia()).collect();
        let mut field = &tokens[..];
        // Behind its attributes.
        while field.first().is_some_and(|token| token.kind == T::Hash) {
            let mut depth = 0;
            let end = field.iter().position(|token| {
                depth += i32::from(token.kind == T::LBracket) - i32::from(token.kind == T::RBracket);
                token.kind == T::RBracket && depth == 0
            });
            field = end.map_or(&[], |end| &field[end + 1..]);
        }
        let modes = field.iter().take_while(|token| matches!(token.kind, T::Ref | T::Mut)).count();
        let Some((name, rest)) = field[modes..].split_first().filter(|(name, _)| matches!(name.kind, T::Ident | T::RawIdent)) else { return };
        if rest.is_empty() {
            self.all.insert(name.start as usize, field[0].start as usize);
        }
        if let Some(of) = of.filter(|_| rest.first().is_none_or(|next| next.kind == T::Colon)) {
            self.in_macros.insert(name.start as usize, of);
        }
    }

    /// The byte of the name of the struct whose field the name at byte `name` is, in the call of a macro.
    pub fn struct_in_macro(&self, name: usize) -> Option<usize> {
        self.in_macros.get(&name).copied()
    }

    /// Adds those between braces that stand behind the name of a struct in the macro call `call`.
    fn add_in_macro(&mut self, tree: &SyntaxTree<'_>, call: NodeId) {
        let tokens: Vec<usize> = (tree.node(call).first as usize..tree.node(call).end as usize).filter(|&token| !tree.tokens[token].is_trivia()).collect();
        let kind = |at: usize| tokens.get(at).map(|&token| tree.tokens[token].kind);
        for at in 1..tokens.len() {
            if kind(at) != Some(T::LBrace) {
                continue;
            }
            let Some(name) = struct_before(tree, &tokens[..at]) else { continue };
            let name = &tree.tokens[name];
            if name.text(tree.src).trim_start_matches("r#").starts_with(char::is_uppercase) {
                self.add_fields(tree, &tokens, at, Some(name.start as usize));
            } else if matches!(kind(at + 1), Some(T::Ident | T::RawIdent)) && kind(at + 2) == Some(T::Comma) {
                // `timespec { secs, nanos }` is no block. Whether it is a struct only its macro knows.
                self.add_fields(tree, &tokens, at, None);
            }
        }
    }

    /// Adds the fields behind the brace at `tokens[open]`, those of the struct whose name starts at `of`.
    fn add_fields(&mut self, tree: &SyntaxTree<'_>, tokens: &[usize], open: usize, of: Option<usize>) {
        let kind = |at: usize| tree.tokens[tokens[at]].kind;
        let (mut depth, mut start) = (0, open + 1);
        for at in open + 1..tokens.len() {
            let is_end = depth == 0 && matches!(kind(at), T::Comma | T::RBrace);
            if is_end && at > start {
                self.add(tree, tokens[start]..tokens[at - 1] + 1, of);
            }
            match kind(at) {
                T::LBrace | T::LParen | T::LBracket => depth += 1,
                T::RBrace | T::RParen | T::RBracket if depth == 0 => return,
                T::RBrace | T::RParen | T::RBracket => depth -= 1,
                T::Comma if depth == 0 => start = at + 1,
                _ => {}
            }
        }
    }

    /// The edits of the bytes `name` of a text, `written` there, when the field or the variable of that name (`kind`) becomes `new_name`.
    pub fn edits(&self, name: Range<usize>, written: &str, kind: DefKind, new_name: &str) -> Vec<(Range<usize>, String)> {
        let is_field = kind == DefKind::Field;
        match self.all.get(&name.start) {
            Some(&start) if start == name.start && is_field => vec![(name, format!("{new_name}: {written}"))],
            Some(&start) if start == name.start => vec![(name, format!("{written}: {new_name}"))],
            Some(&start) if is_field => vec![(start..start, format!("{new_name}: "))],
            Some(&start) => vec![(start..start, format!("{written}: ")), (name, new_name.to_string())],
            None => vec![(name, new_name.to_string())],
        }
    }
}

/// Whether the brackets `tokens` are those of a struct or an enum, with its fields or variants.
fn is_of_item(tree: &SyntaxTree<'_>, tokens: NodeId) -> bool {
    tree.parent(tokens).is_some_and(|of| matches!(tree.kind(of), K::Struct | K::Enum | K::Union))
}

/// The name of the struct whose fields the brace behind the tokens `before` can hold: one stands there, and nothing before it takes a block
/// (`if a == LIMIT {`, `impl Config {`, `-> Config {`).
fn struct_before(tree: &SyntaxTree<'_>, before: &[usize]) -> Option<usize> {
    let token = |at: usize| &tree.tokens[before[at]];
    let mut last = before.len().checked_sub(1)?;
    if token(last).kind == T::Gt {
        // `Config::<u8> {`
        let mut depth = 0;
        let open = (0..=last).rev().find(|&at| {
            depth += i32::from(token(at).kind == T::Gt) - i32::from(token(at).kind == T::Lt);
            depth == 0
        })?;
        last = open.checked_sub(3).filter(|_| token(open - 1).kind == T::Colon && token(open - 2).kind == T::Colon)?;
    }
    if !matches!(token(last).kind, T::Ident | T::RawIdent | T::SelfType) {
        return None;
    }
    let mut depth = 0;
    for at in (0..last).rev() {
        let follows = |kind: T| at > 0 && token(at - 1).kind == kind;
        match token(at).kind {
            T::RParen | T::RBracket => depth += 1,
            T::LParen | T::LBracket if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            T::LParen | T::LBracket | T::LBrace | T::RBrace | T::Comma | T::Semi => break,
            T::Gt if follows(T::Eq) => break,
            T::Gt if follows(T::Minus) => return None,
            T::If | T::While | T::Match | T::For | T::Struct | T::Enum | T::Trait | T::Impl | T::Fn => return None,
            T::Ident if token(at).text(tree.src) == "union" => return None,
            _ => {}
        }
    }
    Some(before[last])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` after a rename of the field `size` to `new`, and after one of the variable, at each place marked with `|`.
    fn renamed(text: &str) -> [String; 2] {
        let plain = text.replace('|', "");
        let places: Vec<usize> = text.match_indices('|').enumerate().map(|(number, (at, _))| at - number).collect();
        let found = Shorthands::of(&plain);
        [DefKind::Field, DefKind::Local].map(|kind| {
            let mut edits: Vec<_> = places.iter().flat_map(|&at| found.edits(at..at + 4, "size", kind, "new")).collect();
            edits.sort_by_key(|(range, _)| (range.start, range.end));
            let mut text = plain.clone();
            edits.into_iter().rev().for_each(|(range, new)| text.replace_range(range, &new));
            text
        })
    }

    #[test]
    fn a_name_that_is_a_field_and_its_value() {
        for (text, field, variable) in [
            ("fn f() { Config { |size } }", "fn f() { Config { new: size } }", "fn f() { Config { size: new } }"),
            // On a line of its own, and with a comment beside it.
            ("fn f() -> Config {\n    Config {\n        // One.\n        |size, // Two.\n        depth,\n    }\n}", "new: size, // Two.", "size: new, // Two."),
            ("fn f() { let Config { ref mut |size, .. } = c; }", "Config { new: ref mut size, .. }", "Config { size: ref mut new, .. }"),
            ("fn f() { match c { a::Config { mut |size } => 1, _ => 2 } }", "{ new: mut size }", "{ size: mut new }"),
            ("fn f() { Config { #[cfg(a[0])] |size } }", "Config { #[cfg(a[0])] new: size }", "Config { #[cfg(a[0])] size: new }"),
            ("fn f() { Self { |size, ..Self::new() } }", "Self { new: size, ..", "Self { size: new, .."),
            // In a macro.
            ("fn f() { vec![Config { |size, depth }, a::Config { depth, |size }]; }", "Config { new: size, depth }, a::Config { depth, new: size }", "Config { size: new, depth }"),
            ("fn f() { matches!(c, Config { ref |size, .. }) }", "Config { new: ref size, .. }", "Config { size: ref new, .. }"),
            ("fn f() { m!(Config { inner: Inner { |size }, depth }) }", "Inner { new: size }", "Inner { size: new }"),
            ("fn f() { m!(if a { 1 } else { 2 }, b => Config { |size }) }", "Config { new: size }", "Config { size: new }"),
            ("fn f() { vec![config { |size, depth }] }", "config { new: size, depth }", "config { size: new, depth }"),
            ("fn f() { vec![Config::<Vec<u8>> { |size }] }", "Config::<Vec<u8>> { new: size }", "Config::<Vec<u8>> { size: new }"),
            ("struct Of<const N: usize = { m!(Config { |size }) }>;", "Config { new: size }", "Config { size: new }"),
        ] {
            let [as_field, as_variable] = renamed(text);
            assert!(as_field.contains(field), "{text}: {as_field}");
            assert!(as_variable.contains(variable), "{text}: {as_variable}");
        }
    }

    #[test]
    fn the_struct_of_a_field_in_a_macro() {
        let text = "fn f() { vec![Config { size, depth: size, of: Inner { size: 1 } }, size]; }";
        let found = Shorthands::of(text);
        let of = |(at, _): (usize, &str)| found.struct_in_macro(at).map_or("-", |start| &text[start..start + 5]);
        assert_eq!(text.match_indices("size").map(of).collect::<Vec<_>>(), ["Confi", "-", "Inner", "-"]);
        assert_eq!(text.match_indices("depth").map(of).collect::<Vec<_>>(), ["Confi"]);
    }

    #[test]
    fn another_name() {
        for text in [
            "fn f() -> Config {\n    build(\"small\",\n        |size,\n        1)\n}",
            "fn f() { Config { |size: 1, depth: |size } }",
            "fn f() -> Config { |size }",
            "fn f() { let a = { |size }; [|size, 1]; (|size, |size) }",
            "fn f() { vec![Config { depth: |size }, |size]; m!(f() -> Config { |size }); m!({ |size, a }); m!(if a == B { |size }); m!(if a == b { |size }, a { |size }) }",
            "struct Config { |size: u8 }",
            "enum Kind { Made { |size: u8 }, Config { |size: u8, depth: u8 } }",
            "fn f() { m! { struct Config { |size, b } match A { |size } } }",
        ] {
            let expected = text.split('|').enumerate().map(|(number, part)| if number == 0 { part.to_string() } else { part.replacen("size", "new", 1) }).collect::<String>();
            assert_eq!(renamed(text), [expected.clone(), expected], "{text}");
        }
    }
}
