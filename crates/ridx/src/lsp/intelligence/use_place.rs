/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Where a new `use` is written: below the imports that a file or an inline module begins with, else below its license,
//! docs and inner attributes. The text is read by its tokens, as a comment and an attribute can go over several lines.

use ridx_syntax::{lex, Token, TokenKind};
use serde_json::{json, Value};

/// The start of a line of the text, where nothing but whole items and comments stands above.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UsePlace {
    /// 0-based.
    pub(crate) line: u32,
    indent: String,
}

impl UsePlace {
    /// The place in the innermost module around the byte `cursor`. `None` when no line starts where an import could be:
    /// `mod a { fn f() {} }`.
    pub(crate) fn at(text: &str, cursor: usize) -> Option<Self> {
        let tokens = lex(text);
        let module = body_of_module(&tokens, cursor);
        let at = match module {
            Some(body) => below_imports(text, body, line_below(text, body))?,
            None => below_imports(text, &tokens, Some(0))?,
        };
        let indent = module.map_or(String::new(), |body| indent_in(text, body));
        Some(Self { line: text[..at].matches('\n').count() as u32, indent })
    }

    /// The edit that writes `use {path};` there.
    pub(crate) fn edit(&self, path: &str) -> Value {
        let start = json!({ "line": self.line, "character": 0 });
        json!({ "range": { "start": start, "end": start }, "newText": format!("{}use {path};\n", self.indent) })
    }
}

/// The tokens between the braces of the innermost inline module around the byte `cursor`, `None` outside of one.
fn body_of_module(tokens: &[Token], cursor: usize) -> Option<&[Token]> {
    let mut open = Vec::new();
    let mut before = [TokenKind::Semi; 2];
    for (i, token) in tokens.iter().enumerate().take_while(|(_, token)| token.range().start < cursor) {
        match token.kind {
            TokenKind::LBrace => open.push((before[0] == TokenKind::Mod).then_some(i + 1)),
            TokenKind::RBrace => drop(open.pop()),
            _ => {}
        }
        if !token.is_trivia() {
            before = [before[1], token.kind];
        }
    }
    let body = &tokens[open.into_iter().rev().flatten().next()?..];
    let mut depth = 0usize;
    let end = body.iter().position(|token| match token.kind {
        TokenKind::LBrace => {
            depth += 1;
            false
        }
        TokenKind::RBrace if depth > 0 => {
            depth -= 1;
            false
        }
        kind => kind == TokenKind::RBrace,
    });
    Some(&body[..end.unwrap_or(body.len())])
}

/// The byte the line of a new import starts at among `tokens`, those of a file or of a module's body, whose first line
/// starts at `top`.
fn below_imports(text: &str, tokens: &[Token], top: Option<usize>) -> Option<usize> {
    let (mut header, mut imports, mut i) = (top, None, 0);
    let mut is_header = true;
    while let Some(token) = tokens.get(i) {
        let range = token.range();
        let taken = match token.kind {
            TokenKind::Whitespace => {
                // A comment is of the header when a blank line follows it (a license), else of the item below it.
                let lines = text[range.clone()].matches('\n').count();
                if is_header && (lines > 1 || lines == 1 && range.start == 0) {
                    header = text[..range.end].rfind('\n').map(|at| at + 1);
                }
                1
            }
            TokenKind::LineComment | TokenKind::BlockComment if !is_docs_of_file(token.text(text)) => 1,
            TokenKind::LineComment | TokenKind::BlockComment | TokenKind::Shebang => {
                header = line_below(text, &tokens[i + 1..]);
                1
            }
            _ => match (attribute(&tokens[i..]), import(&tokens[i..])) {
                (Some((taken, true)), _) if is_header => {
                    header = line_below(text, &tokens[i + taken..]);
                    taken
                }
                (_, Some(taken)) => {
                    is_header = false;
                    imports = line_below(text, &tokens[i + taken..]).or(imports);
                    taken
                }
                _ => break,
            },
        };
        i += taken;
    }
    imports.or(header)
}

/// The byte the line below starts at, when only comments stand between an item and it: `rest` is what follows the item.
fn line_below(text: &str, rest: &[Token]) -> Option<usize> {
    for token in rest {
        match token.kind {
            TokenKind::Whitespace => {
                if let Some(at) = token.text(text).find('\n') {
                    return Some(token.range().start + at + 1);
                }
            }
            TokenKind::LineComment | TokenKind::BlockComment => {}
            _ => return None,
        }
    }
    None
}

/// `//! …` and `/*! … */`: no item can stand above them.
fn is_docs_of_file(comment: &str) -> bool {
    comment.starts_with("//!") || comment.starts_with("/*!")
}

/// How many of `tokens` the attribute at their start takes, and whether it is an inner one (`#![…]`).
pub(super) fn attribute(tokens: &[Token]) -> Option<(usize, bool)> {
    let mut code = significant(tokens).peekable();
    code.next().filter(|&(_, kind)| kind == TokenKind::Hash)?;
    let is_inner = code.next_if(|&(_, kind)| kind == TokenKind::Bang).is_some();
    let mut depth = 0usize;
    for (i, kind) in code {
        match kind {
            TokenKind::LBracket => depth += 1,
            TokenKind::RBracket if depth > 1 => depth -= 1,
            TokenKind::RBracket if depth == 1 => return Some((i + 1, is_inner)),
            _ if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// How many of `tokens` the `use` item at their start takes, its attributes included. One being typed has no `;` yet and
/// ends where its tree does.
fn import(tokens: &[Token]) -> Option<usize> {
    let mut start = 0;
    while let Some((taken, false)) = attribute(&tokens[start..]) {
        start += taken;
    }
    let mut code = significant(tokens).skip_while(|&(i, _)| i < start).peekable();
    if code.next_if(|&(_, kind)| kind == TokenKind::Pub).is_some() && code.next_if(|&(_, kind)| kind == TokenKind::LParen).is_some() {
        code.find(|&(_, kind)| kind == TokenKind::RParen)?;
    }
    let (mut last, _) = code.next().filter(|&(_, kind)| kind == TokenKind::Use)?;
    for (i, kind) in code {
        match kind {
            TokenKind::Semi => return Some(i + 1),
            TokenKind::Ident | TokenKind::RawIdent | TokenKind::Crate | TokenKind::SelfKw | TokenKind::Super | TokenKind::As | TokenKind::Underscore => last = i,
            TokenKind::Colon | TokenKind::Comma | TokenKind::Star | TokenKind::LBrace | TokenKind::RBrace => last = i,
            _ => break,
        }
    }
    Some(last + 1)
}

/// The tokens that are no comments and blanks, with their numbers among `tokens`.
fn significant(tokens: &[Token]) -> impl Iterator<Item = (usize, TokenKind)> + '_ {
    tokens.iter().enumerate().filter(|(_, token)| !token.is_trivia()).map(|(i, token)| (i, token.kind))
}

/// How the lines of a module's body are indented: like the first one with something on it, else deeper than the module.
fn indent_in(text: &str, body: &[Token]) -> String {
    let blanks = |line: &str| line[..line.len() - line.trim_start().len()].to_string();
    let (Some(first), Some(last)) = (body.first(), body.last()) else { return String::new() };
    let lines = text[first.range().start..last.range().end].lines().skip(1);
    lines.filter(|line| !line.trim().is_empty()).map(blanks).next().unwrap_or_else(|| {
        let line_of_module = text[..first.range().start].rfind('\n').map_or(0, |at| at + 1);
        format!("{}    ", blanks(&text[line_of_module..]))
    })
}

#[cfg(test)]
#[path = "tests/use_place_tests.rs"]
mod tests;
