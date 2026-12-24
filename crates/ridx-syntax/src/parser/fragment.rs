/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a fragment of a `macro_rules!` pattern takes of a call: `$x:expr` takes what the grammar reads as an expression.

use super::expr::Restrictions;
use super::{expr, items, patterns, stmts, token_tree, types, Parser};
use crate::syntax_kind::SyntaxKind as K;
use crate::token::{Token, TokenKind as T};

/// The kind of a fragment: `expr` in `$x:expr`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fragment {
    Block,
    Expr,
    Ident,
    Item,
    Lifetime,
    Literal,
    Meta,
    Pat,
    /// A pattern without alternatives at its top.
    PatParam,
    Path,
    Stmt,
    Tt,
    Ty,
    Vis,
}

impl Fragment {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "block" => Fragment::Block,
            "expr" | "expr_2021" => Fragment::Expr,
            "ident" => Fragment::Ident,
            "item" => Fragment::Item,
            "lifetime" => Fragment::Lifetime,
            "literal" => Fragment::Literal,
            "meta" => Fragment::Meta,
            "pat" => Fragment::Pat,
            "pat_param" => Fragment::PatParam,
            "path" => Fragment::Path,
            "stmt" => Fragment::Stmt,
            "tt" => Fragment::Tt,
            "ty" => Fragment::Ty,
            "vis" => Fragment::Vis,
            _ => return None,
        })
    }
}

/// What keeps a fragment one piece in the text of an expansion, where the compiler has it as one token.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Brackets {
    /// `($a) * 2` for `1 + 2`.
    pub round: bool,
    /// `<$t>::new()` for `Vec<u8>`.
    pub angle: bool,
}

/// Operators of more than one character, which are one token tree. The longer ones come first.
const OPERATORS: [&str; 25] =
    ["<<=", ">>=", "...", "..=", "==", "!=", "<=", ">=", "&&", "||", "::", "->", "=>", "<-", "+=", "-=", "*=", "/=", "%=", "^=", "&=", "|=", "<<", ">>", ".."];

/// The tokens of a macro call, without spaces and comments.
pub(crate) struct Call<'a> {
    src: &'a str,
    order: Vec<u32>,
}

impl<'a> Call<'a> {
    pub(crate) fn new(src: &'a str, tokens: &[Token]) -> Self {
        Self { src, order: (0..tokens.len() as u32).collect() }
    }

    /// Where the fragment `what` ends that starts at the token `from` of `tokens`, all of the call or one of its groups. `None` when
    /// none starts there. Code that is not finished (`self.`) is taken as far as it goes.
    pub(crate) fn fragment(&self, tokens: &[Token], from: usize, what: Fragment) -> Option<(usize, Brackets)> {
        let mut p = Parser {
            src: self.src,
            tokens,
            sig: &self.order[..tokens.len()],
            pos: from,
            events: Vec::new(),
            nodes_count: 0,
            target_offset: None,
            focused_span: None,
            skipped_fn: false,
            #[cfg(debug_assertions)]
            fuel: 0,
        };
        let p = &mut p;
        let mut brackets = Brackets::default();
        match what {
            Fragment::Vis => {
                items::visibility(p);
                return Some((p.pos, brackets));
            }
            Fragment::Ident if matches!(p.current()?, T::Ident | T::RawIdent) || p.current()?.is_keyword() => p.bump(),
            Fragment::Lifetime if p.at(T::Lifetime) => p.bump(),
            Fragment::Literal => {
                let at = usize::from(p.at(T::Minus));
                if p.nth(at).is_some_and(|kind| kind.is_literal() || (at == 0 && matches!(kind, T::True | T::False))) {
                    p.bump_n(at + 1);
                }
            }
            Fragment::Tt => tt(p),
            Fragment::Block if p.at(T::LBrace) => token_tree(p),
            // Neither is an expression by itself.
            Fragment::Expr if p.at(T::Let) || p.at(T::Underscore) => {}
            Fragment::Expr => brackets.round = expr::expr(p).is_some_and(|expr| !is_one_operand(expr.kind())),
            Fragment::Item => _ = items::item(p),
            Fragment::Meta => meta(p),
            Fragment::Pat => patterns::pattern(p),
            Fragment::PatParam => patterns::pattern_no_top_alt(p),
            Fragment::Path => types::path(p, types::PathMode::Type),
            Fragment::Stmt => stmt(p),
            Fragment::Ty => {
                types::type_(p);
                let taken = &tokens[from..p.pos];
                brackets.round = is_sum(taken);
                brackets.angle = taken.iter().any(|t| !matches!(t.kind, T::Ident | T::RawIdent | T::SelfType | T::SelfKw | T::Super | T::Crate | T::Colon));
            }
            _ => {}
        }
        (p.pos > from).then_some((p.pos, brackets))
    }
}

fn is_one_operand(kind: K) -> bool {
    !matches!(
        kind,
        K::PrefixExpr
            | K::RefExpr
            | K::BinExpr
            | K::CastExpr
            | K::RangeExpr
            | K::ClosureExpr
            | K::ReturnExpr
            | K::BreakExpr
            | K::YieldExpr
            | K::BecomeExpr
            | K::IfExpr
            | K::MatchExpr
            | K::LoopExpr
            | K::WhileExpr
            | K::ForExpr
            | K::RecordExpr
    )
}

/// Whether the type is `A + B`, in front of which `&` takes `A` only.
fn is_sum(ty: &[Token]) -> bool {
    let mut depth = 0i32;
    ty.iter().enumerate().any(|(i, t)| {
        match t.kind {
            T::LParen | T::LBracket | T::LBrace | T::Lt => depth += 1,
            T::Gt if i > 0 && ty[i - 1].kind == T::Minus => {}
            T::RParen | T::RBracket | T::RBrace | T::Gt => depth -= 1,
            _ => {}
        }
        depth == 0 && t.kind == T::Plus
    })
}

/// A token tree: a group, an operator or another token.
fn tt(p: &mut Parser<'_>) {
    match p.current() {
        None | Some(T::RParen | T::RBracket | T::RBrace) => {}
        Some(T::LParen | T::LBracket | T::LBrace) => token_tree(p),
        _ => {
            let operator = OPERATORS.iter().find(|op| p.at_op(op));
            p.bump_n(operator.map_or(1, |op| op.len()));
        }
    }
}

/// The inside of an attribute: `test`, `derive(Clone)`, `doc = "…"`, `unsafe(no_mangle)`.
fn meta(p: &mut Parser<'_>) {
    if p.at(T::Unsafe) && p.nth_at(1, T::LParen) {
        p.bump();
    } else {
        types::path(p, types::PathMode::Expr);
    }
    if matches!(p.current(), Some(T::LParen | T::LBracket | T::LBrace)) {
        token_tree(p);
    } else if p.at(T::Eq) && !p.at_op("=>") && !p.at_op("==") {
        p.bump();
        expr::expr(p);
    }
}

/// A statement without its `;`, which only an item keeps.
fn stmt(p: &mut Parser<'_>) {
    items::attrs(p);
    if p.at(T::Let) {
        stmts::let_without_semi(p);
    } else if items::at_item_start(p) {
        items::item(p);
    } else {
        expr::expr_bp(p, 1, Restrictions { no_struct: false, stmt: true });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text that the fragment `what` takes of `call`.
    fn taken<'s>(what: &str, call: &'s str) -> Option<&'s str> {
        let tokens: Vec<Token> = crate::lexer::lex(call).into_iter().filter(|t| !t.is_trivia()).collect();
        let (end, _) = Call::new(call, &tokens).fragment(&tokens, 0, Fragment::named(what).unwrap())?;
        Some(end.checked_sub(1).map_or("", |last| &call[..tokens[last].end as usize]))
    }

    #[test]
    fn a_fragment_ends_where_the_grammar_ends_it() {
        for (what, call, expected) in [
            ("expr", "a + b * 2, c", "a + b * 2"),
            ("expr", "x.iter().map(|y| y + 1) => z", "x.iter().map(|y| y + 1)"),
            ("expr", "if a { b } else { c } , d", "if a { b } else { c }"),
            ("expr", "Vec::<u8>::new(); x", "Vec::<u8>::new()"),
            ("expr", "a < b, c > d", "a < b"),
            ("expr", "self. , 1", "self."),
            ("ty", "HashMap<String, Vec<u8>>, u8", "HashMap<String, Vec<u8>>"),
            ("ty", "&'a mut dyn Fn(u8) -> u8 + 'a = x", "&'a mut dyn Fn(u8) -> u8"),
            ("ty", "dyn A + Send { }", "dyn A + Send"),
            ("ty", "Option<u8> { Some(1) }", "Option<u8>"),
            ("path", "std::vec::Vec<u8> => 1", "std::vec::Vec<u8>"),
            ("pat", "Some(1) | None => 1", "Some(1) | None"),
            ("pat_param", "Some(1) | None => 1", "Some(1)"),
            ("pat", "Foo { a, .. } if a => 1", "Foo { a, .. }"),
            ("stmt", "let x: u8 = 1; y", "let x: u8 = 1"),
            ("stmt", "use a::b; y", "use a::b;"),
            ("stmt", "x.y(); z", "x.y()"),
            ("item", "#[a] pub struct S(u8); struct T;", "#[a] pub struct S(u8);"),
            ("item", "fn f() {} fn g() {}", "fn f() {}"),
            ("meta", "derive(Clone, Copy), x", "derive(Clone, Copy)"),
            ("meta", "doc = concat!(\"a\", \"b\"), x", "doc = concat!(\"a\", \"b\")"),
            ("meta", "cfg::attr", "cfg::attr"),
            ("vis", "pub(in crate::a) x", "pub(in crate::a)"),
            ("vis", "pub (u8, u8)", "pub"),
            ("vis", "x", ""),
            ("lifetime", "'a, 'b", "'a"),
            ("literal", "-1.5 x", "-1.5"),
            ("ident", "type x", "type"),
            ("block", "{ a; b } c", "{ a; b }"),
            ("tt", "=> x", "=>"),
            ("tt", "..=5", "..="),
            ("tt", ":: a", "::"),
            ("tt", "(a, b) c", "(a, b)"),
            ("tt", "- 1", "-"),
        ] {
            assert_eq!(taken(what, call), Some(expected), "{what} of `{call}`");
        }
        for (what, call) in
            [("expr", "=> x"), ("expr", "let x = 1"), ("ident", "_"), ("ident", "'a"), ("lifetime", "a"), ("literal", "a"), ("ty", ", u8"), ("path", "?Sized"), ("tt", ")")]
        {
            assert_eq!(taken(what, call), None, "{what} of `{call}`");
        }
    }
}
