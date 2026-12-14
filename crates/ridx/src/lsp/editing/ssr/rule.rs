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
//! binds to a whole expression (or type) and the replacement uses. Both sides are parsed as Rust, with each
//! placeholder spelled as an identifier the parser takes for a path; a `$` in a literal or a comment is text.

use ridx_syntax::{parse, NodeId, SyntaxKind as K, SyntaxTree, TokenKind as T};

/// The identifier a placeholder `$name` is parsed as.
const PREFIX: &str = "__ridx_ph_";

/// What the pattern is: one expression, or one type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Expr,
    Type,
}

/// Rust source wrapped so a fragment of one shape parses, and the fragment's byte range in it.
#[derive(Debug, Clone)]
pub(crate) struct Fragment {
    pub source: String,
    pub at: std::ops::Range<usize>,
}

impl Fragment {
    fn new(shape: Shape, spelled: &str) -> Fragment {
        let (before, after) = match shape {
            Shape::Expr => ("fn __ridx_ssr() {\n", "\n;}\n"),
            Shape::Type => ("type __RidxSsr = ", ";\n"),
        };
        Fragment { source: format!("{before}{spelled}{after}"), at: before.len()..before.len() + spelled.len() }
    }

    /// The fragment's node in `tree` (the tree of [`Fragment::source`]), when it parses whole as one `shape`.
    pub(crate) fn root(&self, tree: &SyntaxTree, shape: Shape) -> Option<NodeId> {
        let wanted = |k: K| match shape {
            Shape::Expr => k.is_expr(),
            Shape::Type => k.is_type(),
        };
        tree.descendants(tree.root()).find(|&n| wanted(tree.kind(n)) && tree.range(n) == self.at)
    }

    fn parses(&self, shape: Shape) -> Option<K> {
        let tree = parse(&self.source);
        if tree.errors().next().is_some() {
            return None;
        }
        self.root(&tree, shape).map(|r| tree.kind(r))
    }
}

/// One reading of the rule: the pattern and the replacement, both of one shape.
#[derive(Debug, Clone)]
pub(crate) struct Reading {
    pub shape: Shape,
    pub pattern: Fragment,
    pub replacement: Fragment,
}

/// A rule parsed: each shape both of its sides parse as (`&$t ==>> $t` is an expression and a type), the type
/// first when the expression reads `Vec<$t>` as comparisons.
#[derive(Debug)]
pub(crate) struct Rule {
    pub readings: Vec<Reading>,
}

impl Rule {
    /// The rule `text`, or why it is not one.
    pub(crate) fn parse(text: &str) -> Result<Rule, String> {
        // The separator outside literals and comments: `foo("==>>") ==>> bar()` (ocr review of 5bc919ae), as punctuation
        // tokens with nothing between them.
        let toks = ridx_syntax::lex(text);
        let sep = (0..toks.len())
            .find_map(|i| {
                let mut spelled = String::new();
                let mut j = i;
                while j < toks.len() && spelled.len() < 4 && (j == i || toks[j].start == toks[j - 1].end) && !toks[j].is_trivia() {
                    spelled.push_str(toks[j].text(text));
                    j += 1;
                }
                (spelled == "==>>" && toks[i].text(text).starts_with('=')).then(|| (toks[i].start as usize, toks[j - 1].end as usize))
            })
            .ok_or("A structural rule is `pattern ==>> replacement`")?;
        let (pattern, replacement) = (&text[..sep.0], &text[sep.1..]);
        let (pattern, replacement) = (pattern.trim(), replacement.trim());
        if pattern.is_empty() {
            return Err("The rule's pattern is empty".into());
        }
        let (spelled, placeholders) = spell(pattern)?;
        let (spelled_replacement, used) = spell(replacement)?;
        if let Some(missing) = used.iter().find(|u| !placeholders.contains(u)) {
            return Err(format!("The replacement uses `${missing}`, which the pattern does not bind"));
        }
        let mut readings: Vec<(Reading, K)> = Vec::new();
        let mut pattern_parses = false;
        for shape in [Shape::Expr, Shape::Type] {
            let pat = Fragment::new(shape, &spelled);
            let Some(kind) = pat.parses(shape) else { continue };
            pattern_parses = true;
            // The replacement must be Rust of the same shape (review of f193e5be: `f($x) ==>> ???` gave `???`).
            let rep = Fragment::new(shape, &spelled_replacement);
            if rep.parses(shape).is_some() {
                readings.push((Reading { shape, pattern: pat, replacement: rep }, kind));
            }
        }
        if !pattern_parses {
            return Err(format!("The pattern `{pattern}` is neither one Rust expression nor one type"));
        }
        if readings.is_empty() {
            return Err(format!("The replacement `{replacement}` is not one Rust expression or type of the pattern's shape"));
        }
        // `Vec<$t>` reads as a chain of comparisons too: a type, when it is one.
        if readings.len() == 2 && readings[0].1 == K::BinExpr {
            readings.remove(0);
        }
        Ok(Rule { readings: readings.into_iter().map(|(r, _)| r).collect() })
    }
}

/// The placeholder `ident` stands for, if it is one.
pub(crate) fn placeholder(ident: &str) -> Option<&str> {
    ident.strip_prefix(PREFIX)
}

/// The placeholder node `id` of a fragment's tree is, if it is one: a path of one segment spelled as a placeholder.
pub(crate) fn placeholder_of<'p>(tree: &'p SyntaxTree, id: NodeId) -> Option<&'p str> {
    if !matches!(tree.kind(id), K::PathExpr | K::PathType) {
        return None;
    }
    placeholder(tree.text(id))
}

/// `text` with each `$name` outside literals and comments spelled as an identifier, and the names in order of
/// first use (review of f193e5be: `1 ==>> "$"` is a rule).
fn spell(text: &str) -> Result<(String, Vec<String>), String> {
    let toks = ridx_syntax::lex(text);
    // A constraint is `$` before `{` in the code, not in a literal: `1 ==>> "${value}"` is a rule (ocr review of 5bc919ae).
    if toks.windows(2).any(|w| w[0].kind == T::Dollar && w[1].kind == T::LBrace && w[0].end == w[1].start) {
        return Err("Placeholder constraints (`${name:...}`) are not supported: use `$name`".into());
    }
    let mut out = String::with_capacity(text.len());
    let mut names: Vec<String> = Vec::new();
    let mut at = 0;
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i];
        if t.kind != T::Dollar {
            i += 1;
            continue;
        }
        let name = toks.get(i + 1).filter(|n| n.start == t.end && matches!(n.kind, T::Ident | T::RawIdent)).map(|n| n.text(text));
        let Some(name) = name else { return Err("A `$` in the rule names no placeholder".into()) };
        out.push_str(&text[at..t.start as usize]);
        out.push_str(PREFIX);
        out.push_str(name);
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
        at = toks[i + 1].end as usize;
        i += 2;
    }
    out.push_str(&text[at..]);
    Ok((out, names))
}

/// How tightly an expression holds together, as Rust's precedence ranks it: 100 for one no operator splits (a path,
/// a call, a method call, a literal, parentheses), down to 10 for an assignment and 0 for a closure, `return`, ..
pub(crate) fn precedence(tree: &SyntaxTree, id: NodeId) -> u8 {
    match tree.kind(id) {
        K::PrefixExpr | K::RefExpr => 90,
        K::CastExpr => 80,
        K::BinExpr => binary(&operator(tree, id)),
        K::RangeExpr => 20,
        K::ClosureExpr | K::ReturnExpr | K::BreakExpr | K::YieldExpr | K::BecomeExpr | K::LetExpr => 0,
        k if k.is_type() => 100,
        _ => 100,
    }
}

/// The operator of a binary expression `id`, its own significant tokens (`>` `>` of `a >> b` too).
pub(crate) fn operator(tree: &SyntaxTree, id: NodeId) -> String {
    tree.own_tokens(id).filter(|(_, t)| !t.is_trivia()).map(|(_, t)| t.text(tree.src)).collect()
}

fn binary(op: &str) -> u8 {
    match op {
        "*" | "/" | "%" => 70,
        "+" | "-" => 60,
        "<<" | ">>" => 55,
        "&" => 50,
        "^" => 45,
        "|" => 40,
        "==" | "!=" | "<" | ">" | "<=" | ">=" => 35,
        "&&" => 30,
        "||" => 25,
        _ => 10,
    }
}

/// The least precedence an expression needs to stand as child `child` of `parent` without parentheses; 0 where any
/// expression fits (an argument, a binding's value, a block's tail).
pub(crate) fn needed(tree: &SyntaxTree, parent: NodeId, child: NodeId) -> u8 {
    let first = tree.children(parent).find(|&c| tree.kind(c).is_expr()) == Some(child);
    match tree.kind(parent) {
        K::MethodCallExpr | K::CallExpr | K::FieldExpr | K::TryExpr | K::AwaitExpr | K::IndexExpr if first => 100,
        K::PrefixExpr | K::RefExpr => 90,
        K::CastExpr => 80,
        K::BinExpr => {
            let p = binary(&operator(tree, parent));
            match p {
                // Assignment groups to the right; comparisons do not chain.
                10 => p + u8::from(first),
                35 => p + 1,
                _ => p + u8::from(!first),
            }
        }
        K::RangeExpr => 21,
        _ => 0,
    }
}

/// The precedence of `text` read as one expression (100 for a type, or text that is not one expression).
pub(crate) fn precedence_of(text: &str, shape: Shape) -> u8 {
    if shape == Shape::Type {
        return 100;
    }
    let frag = Fragment::new(Shape::Expr, text);
    let tree = parse(&frag.source);
    frag.root(&tree, Shape::Expr).map_or(100, |r| precedence(&tree, r))
}

/// A path of a fragment's tree as its names spell it, without generic arguments (`Option` of `Option<u8>`, `a::B::new`
/// of `a::B::<u8>::new`).
pub(crate) fn segments(tree: &SyntaxTree, path: NodeId) -> String {
    let lead = tree.tokens_of(path).iter().find(|t| !t.is_trivia()).is_some_and(|t| t.kind == T::Colon);
    let names: Vec<&str> = tree.children(path).filter(|&c| tree.kind(c) == K::PathSegment).filter_map(|seg| tree.own_tokens(seg).next().map(|(_, t)| t.text(tree.src))).collect();
    format!("{}{}", if lead { "::" } else { "" }, names.join("::"))
}
