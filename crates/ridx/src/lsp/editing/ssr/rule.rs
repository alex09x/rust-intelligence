/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A structural rule, `pattern ==>> replacement`, as rust-analyzer writes it: `$name` is a placeholder the pattern
//! binds to a whole expression (or type) and the replacement uses. The pattern is parsed as Rust, with each
//! placeholder spelled as an identifier the parser takes for a path.

use ridx_syntax::{parse, NodeId, SyntaxKind as K, SyntaxTree};

/// The identifier a placeholder `$name` is parsed as.
const PREFIX: &str = "__ridx_ph_";

/// What the pattern is: one expression, or one type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Expr,
    Type,
}

/// A rule parsed: the pattern's Rust source (wrapped so it parses), the byte range of the pattern in it, its shape,
/// and the replacement as written.
#[derive(Debug)]
pub(crate) struct Rule {
    pub source: String,
    pub at: std::ops::Range<usize>,
    pub shape: Shape,
    pub replacement: String,
}

impl Rule {
    /// The rule `text`, or why it is not one.
    pub(crate) fn parse(text: &str) -> Result<Rule, String> {
        let (pattern, replacement) = text.split_once("==>>").ok_or("A structural rule is `pattern ==>> replacement`")?;
        let (pattern, replacement) = (pattern.trim(), replacement.trim());
        if pattern.is_empty() {
            return Err("The rule's pattern is empty".into());
        }
        if text.contains("${") {
            return Err("Placeholder constraints (`${name:...}`) are not supported: use `$name`".into());
        }
        let (spelled, placeholders) = spell(pattern)?;
        let (_, used) = spell(replacement)?;
        if let Some(missing) = used.iter().find(|u| !placeholders.contains(u)) {
            return Err(format!("The replacement uses `${missing}`, which the pattern does not bind"));
        }
        let mut parsed: Vec<(Rule, K)> = Vec::new();
        for (shape, before, after) in [(Shape::Expr, "fn __ridx_ssr() {\n", "\n;}\n"), (Shape::Type, "type __RidxSsr = ", ";\n")] {
            let source = format!("{before}{spelled}{after}");
            let at = before.len()..before.len() + spelled.len();
            let rule = Rule { source, at, shape, replacement: replacement.to_string() };
            let tree = parse(&rule.source);
            if tree.errors().next().is_none() {
                if let Some(root) = rule.root(&tree) {
                    let kind = tree.kind(root);
                    parsed.push((rule, kind));
                }
            }
        }
        // `Vec<$t>` reads as a chain of comparisons too: a type, when it is one.
        let prefer_type = parsed.len() == 2 && parsed[0].1 == K::BinExpr;
        let pick = if prefer_type { parsed.pop() } else { parsed.into_iter().next() };
        pick.map(|(rule, _)| rule).ok_or_else(|| format!("The pattern `{pattern}` is neither one Rust expression nor one type"))
    }

    /// The pattern's node in `tree` (the tree of [`Rule::source`]).
    pub(crate) fn root(&self, tree: &SyntaxTree) -> Option<NodeId> {
        let wanted = |k: K| match self.shape {
            Shape::Expr => k.is_expr(),
            Shape::Type => k.is_type(),
        };
        tree.descendants(tree.root()).find(|&n| wanted(tree.kind(n)) && tree.range(n) == self.at)
    }
}

/// The placeholder `ident` stands for, if it is one.
pub(crate) fn placeholder(ident: &str) -> Option<&str> {
    ident.strip_prefix(PREFIX)
}

/// `text` with each `$name` spelled as an identifier, and the names in order of first use.
fn spell(text: &str) -> Result<(String, Vec<String>), String> {
    let mut out = String::with_capacity(text.len());
    let mut names: Vec<String> = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let mut name = String::new();
        while let Some(&(_, n)) = chars.peek() {
            if !(n.is_alphanumeric() || n == '_') {
                break;
            }
            name.push(n);
            chars.next();
        }
        if name.is_empty() {
            return Err("A `$` in the rule names no placeholder".into());
        }
        out.push_str(PREFIX);
        out.push_str(&name);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok((out, names))
}

/// The replacement with each `$name` taken from `value`.
pub(crate) fn fill(replacement: &str, mut value: impl FnMut(&str, Slot) -> String) -> String {
    let mut out = String::with_capacity(replacement.len());
    let mut i = 0;
    while i < replacement.len() {
        let c = replacement[i..].chars().next().unwrap_or(' ');
        if c != '$' {
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        let start = i + 1;
        let end = replacement[start..].char_indices().find(|&(_, n)| !(n.is_alphanumeric() || n == '_')).map_or(replacement.len(), |(j, _)| start + j);
        let before = replacement[..i].trim_end().chars().last();
        let after = replacement[end..].trim_start().chars().next();
        // A whole slot (an argument, a binding's value) takes any expression; a part of a bigger one (a receiver, an
        // operand) needs one that binds tighter.
        let whole = before.is_none_or(|b| matches!(b, '(' | ',' | '{' | '[' | '=' | '>')) && after.is_none_or(|a| matches!(a, ')' | ',' | '}' | ']' | ';'));
        out.push_str(&value(&replacement[start..end], if whole { Slot::Whole } else { Slot::Part }));
        i = end;
    }
    out
}

/// `replacement` with each whole path spelled `from` (not part of a longer path, a placeholder or a field) spelled
/// `to`.
pub(crate) fn respell(replacement: &str, from: &str, to: &str) -> String {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(replacement.len());
    let mut rest = replacement;
    let mut consumed = 0;
    while let Some(i) = rest.find(from) {
        let at = consumed + i;
        let before = replacement[..at].chars().last();
        let after = &replacement[at + from.len()..];
        let whole = before.is_none_or(|b| !ident(b) && b != '$' && b != '.' && b != ':') && !after.starts_with(ident) && !after.starts_with("::");
        out.push_str(&rest[..i]);
        out.push_str(if whole { to } else { from });
        rest = &rest[i + from.len()..];
        consumed = at + from.len();
    }
    out.push_str(rest);
    out
}

/// Where a placeholder stands in the replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Whole,
    Part,
}
