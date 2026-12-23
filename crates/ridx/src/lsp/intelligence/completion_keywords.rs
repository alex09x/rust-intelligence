/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The keywords rust-analyzer completes where a name is typed (not after `.` or `::`). Which ones depends on the place
//! the name takes in the syntax tree: a statement of a block, a value, a condition, a type, a pattern, an item list or
//! the modifiers of an item; `return`'s text on whether the function it leaves returns `()`. The tree is parsed with a
//! placeholder name at the cursor, as rust-analyzer does, so that a name not typed yet has a node too.

use crate::lsp::editing::action_parse::follows_keyword;
use ridx_format::raw_names;
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, TokenKind};
use serde_json::{json, Value};

/// LSP `CompletionItemKind.Keyword`.
pub(super) const KEYWORD_KIND: u64 = 14;

/// The name parsed at the cursor in place of the one being typed (rust-analyzer's).
const PLACEHOLDER: &str = "intellijRulezz";

/// The keywords that start an item, in rust-analyzer's order, with the snippet accepting each inserts.
const ITEMS: [(&str, &str); 15] = [
    ("enum", "enum $1 {\n    $0\n}"),
    ("mod", "mod $0"),
    ("static", "static $0"),
    ("struct", "struct $0"),
    ("trait", "trait $1 {\n    $0\n}"),
    ("union", "union $1 {\n    $0\n}"),
    ("use", "use $0;"),
    ("impl", "impl $1 {\n    $0\n}"),
    ("impl for", "impl $1 for $2 {\n    $0\n}"),
    ("extern", "extern $0"),
    ("type", "type $0"),
    ("fn", "fn $1($2) {\n    $0\n}"),
    ("unsafe", "unsafe $0"),
    ("const", "const $0"),
    ("async", "async $0"),
];

const VISIBILITIES: [(&str, &str); 3] = [("pub(crate)", "pub(crate) $0"), ("pub(super)", "pub(super) $0"), ("pub", "pub $0")];

type Keywords = Vec<(&'static str, String)>;

/// The keyword items for the name typed at byte `cursor` of `text`, each with its snippet as `insertText` (the edit
/// is made by [`super::completion_edits::apply`]). Those the typed part of the name matches, in order and ignoring
/// case (`rn` matches `return`), as the editor filters them; rust-analyzer sends them all. `type_certain`: only a type
/// can follow, as the text before the name tells (a field of a struct, whose body the tree leaves unparsed).
/// `is_crate_root`: the document is a crate's root file, where `super::` names nothing. Their `sortText` puts them
/// after the names in scope and before those that come with an import, as rust-analyzer ranks them.
pub(super) fn keyword_items(text: &str, cursor: usize, type_certain: bool, is_crate_root: impl Fn() -> bool) -> Vec<Value> {
    let typed = text.get(..cursor).map_or("", |t| &t[t.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').len()..]);
    keywords(text, cursor, type_certain, &is_crate_root)
        .into_iter()
        .filter(|(label, _)| {
            let mut rest = label.chars();
            typed.chars().all(|c| rest.any(|l| l.eq_ignore_ascii_case(&c)))
        })
        .map(|(label, snippet)| json!({ "label": label, "kind": KEYWORD_KIND, "insertText": snippet, "sortText": format!("0~{label}") }))
        .collect()
}

/// What a keyword inserts without snippet support: its snippet when it has no placeholder (`break;`, `self::`), else
/// the keyword. rust-analyzer inserts the label there, which for `letm` and `impl for` is no Rust.
pub(super) fn plain_text<'a>(label: &'a str, snippet: &'a str) -> &'a str {
    match label {
        _ if !snippet.contains('$') => snippet,
        "letm" => "let mut",
        "impl for" => "impl",
        keyword => keyword,
    }
}

pub(super) fn keywords(text: &str, cursor: usize, type_certain: bool, is_crate_root: &dyn Fn() -> bool) -> Keywords {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return Vec::new();
    }
    // Next to the `r#` of a name the placeholder would break the name in two.
    let name = raw_names::typed_at(text, cursor);
    let word = if text[name.clone()].starts_with("r#") { name.start + "r#".len() } else { name.start };
    let (typed, rest) = (&text[word..cursor.max(word)], &text[cursor.max(word)..]);
    let src = format!("{}{typed}{PLACEHOLDER}{rest}", &text[..name.start]);
    let cursor = name.start + typed.len();
    let tree = ridx_syntax::parse(&src);
    let leaf = tree.covering(cursor);
    let word_start = src[..cursor].trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').len();
    let mut out = Vec::new();
    let paths = |out: &mut Keywords| {
        out.push(("self::", "self::".into()));
        out.push(("crate::", "crate::".into()));
        if tree.ancestors(leaf).any(|a| tree.kind(a) == K::Module) || !is_crate_root() {
            out.push(("super::", "super::".into()));
        }
    };
    // After `pub`, `async`, `unsafe` or `extern`, in an item list or a block, an item goes on.
    let mods = modifiers(&tree, &src, word_start);
    if mods.vis || mods.is_async || mods.is_unsafe || mods.is_extern || mods.other {
        let skipped = [K::Path, K::PathExpr, K::ExprStmt, K::Error, K::ClosureExpr, K::ParamList];
        let holder = tree.ancestors(leaf).find(|&a| !skipped.contains(&tree.kind(a)));
        if let Some(container) = holder.filter(|_| matches!(tree.kind(leaf), K::PathSegment | K::Error)).and_then(|h| container_of(&tree, h, true)) {
            item_list(container, &mods, &mut out, paths);
        }
        return out;
    }
    match tree.kind(leaf) {
        K::PathSegment => {
            let Some(path) = tree.parent(leaf).filter(|&p| tree.children(p).count() == 1) else { return out };
            match tree.parent(path).map(|owner| (owner, tree.kind(owner))) {
                Some((expr, K::PathExpr)) => {
                    paths(&mut out);
                    expression(&place_of(&tree, expr, false), &mut out);
                }
                Some((_, K::PathType)) => type_keywords(&mut out, paths),
                _ => {}
            }
        }
        // A binding being named: `let x`, a parameter, an arm's or a `for`'s pattern.
        K::Name => {
            let binding = tree.parent(leaf).filter(|&p| tree.kind(p) == K::IdentPat);
            if binding.is_some_and(|p| !tree.own_tokens(p).any(|(_, t)| matches!(t.kind, TokenKind::Mut | TokenKind::Ref))) {
                out.push(("ref", "ref $0".into()));
                out.push(("mut", "mut $0".into()));
            }
        }
        K::Error => {
            if let Some(container) = tree.parent(leaf).and_then(|p| container_of(&tree, p, false)) {
                item_list(container, &mods, &mut out, paths);
            }
        }
        K::TokenTree => match tree.parent(leaf).map(|p| (p, tree.kind(p))) {
            // A macro's argument in a body (`info!("{}", x)`, `vec![x]`): an expression the macro takes as a value.
            Some((call, K::MacroCall)) if names_at(&tree, leaf, cursor) && tree.ancestors(call).any(|a| tree.kind(a) == K::BlockExpr) => {
                paths(&mut out);
                expression(&place_of(&tree, call, true), &mut out);
            }
            Some((_, K::Struct | K::Union | K::Enum)) if type_certain => type_keywords(&mut out, paths),
            // A name of a nested use tree (`use std::{io, x}`): only `self` names a module there.
            Some((use_item, K::Use))
                if names_at(&tree, leaf, cursor)
                    && src[tree.range(use_item).start..tree.range(leaf).start].trim_end().ends_with("::")
                    && src[..word_start].trim_end().ends_with(['{', ',']) =>
            {
                out.push(("self", "self".into()));
            }
            _ => {}
        },
        // `use x`: the first segment of the path.
        K::Use if follows_keyword(&src, word_start, "use") => paths(&mut out),
        _ => {}
    }
    out
}

/// Whether the token of `tree_node` at byte `at` is a name (not a string, a number or a comment).
fn names_at(tree: &SyntaxTree<'_>, tree_node: NodeId, at: usize) -> bool {
    tree.tokens_of(tree_node).iter().find(|t| (t.start as usize) <= at && at < t.end as usize).is_some_and(|t| t.kind == TokenKind::Ident)
}

fn type_keywords(out: &mut Keywords, paths: impl Fn(&mut Keywords)) {
    paths(out);
    out.extend([("fn", "fn($1)"), ("dyn", "dyn $0"), ("impl", "impl $0"), ("for", "for<$1>")].map(|(l, s)| (l, s.to_string())));
}

/// What rust-analyzer's expression keywords depend on.
#[derive(Debug, Default)]
struct Place {
    /// A statement of a block, or its tail.
    in_block: bool,
    /// Where a value is taken: `if` comes with its `else`.
    in_value: bool,
    /// The condition of an `if`, a `while` or a match guard: `let` may come.
    in_condition: bool,
    /// Right after an `if` expression of the block.
    after_if: bool,
    /// After `&`: `raw` and `mut` may come.
    after_amp: bool,
    /// The value of a `let` without its `;`: a snippet ending with a block gets it.
    incomplete_let: bool,
    /// Inside a loop's body, where `break` and `continue` go.
    in_loop: bool,
    /// Whether the function, closure or async block `return` leaves returns `()`; `None` outside of one.
    returns_unit: Option<bool>,
}

/// The place of the expression `expr` (a macro call, for its arguments: `macro_arg`).
fn place_of(tree: &SyntaxTree<'_>, expr: NodeId, macro_arg: bool) -> Place {
    let parent = tree.parent(expr);
    let parent_kind = parent.map(|p| tree.kind(p));
    let stmt = parent.filter(|_| parent_kind == Some(K::ExprStmt)).unwrap_or(expr);
    let block = tree.parent(stmt).filter(|&b| tree.kind(b) == K::BlockExpr && !macro_arg);
    let nth_child = |p: NodeId, n: usize| tree.children(p).nth(n) == Some(expr);
    let in_value = macro_arg
        || parent.is_some_and(|p| match tree.kind(p) {
            K::LetStmt | K::ArgList | K::ArrayExpr | K::ParenExpr | K::BreakExpr | K::ReturnExpr | K::PrefixExpr | K::RecordExprField => true,
            K::BinExpr | K::IndexExpr => nth_child(p, 1),
            _ => false,
        });
    let own = |p: NodeId, kind: TokenKind| tree.own_tokens(p).any(|(_, t)| t.kind == kind);
    Place {
        in_block: block.is_some(),
        in_value: in_value && block.is_none(),
        in_condition: !macro_arg
            && parent.is_some_and(|p| match tree.kind(p) {
                K::IfExpr | K::WhileExpr => nth_child(p, 0),
                K::MatchGuard => true,
                _ => false,
            }),
        after_if: block.is_some_and(|b| {
            let prev = tree.children(b).take_while(|&c| c != stmt).last();
            prev.is_some_and(|p| tree.kind(p) == K::IfExpr || (tree.kind(p) == K::ExprStmt && tree.children(p).next().is_some_and(|e| tree.kind(e) == K::IfExpr)))
        }),
        after_amp: !macro_arg && parent.is_some_and(|p| tree.kind(p) == K::RefExpr && !own(p, TokenKind::Mut)),
        incomplete_let: !macro_arg && parent.is_some_and(|p| tree.kind(p) == K::LetStmt && !own(p, TokenKind::Semi)),
        in_loop: in_loop(tree, expr),
        returns_unit: returns_unit(tree, expr),
    }
}

/// Whether `node` is in the body of a loop, not past a function, a closure or an async block, which `break` cannot
/// leave (rust-analyzer's `is_in_breakable` goes past the async block).
fn in_loop(tree: &SyntaxTree<'_>, node: NodeId) -> bool {
    let mut child = node;
    while let Some(a) = tree.parent(child) {
        match tree.kind(a) {
            K::Fn | K::ClosureExpr => return false,
            K::BlockExpr if tree.own_tokens(a).any(|(_, t)| t.kind == TokenKind::Async) => return false,
            K::LoopExpr | K::WhileExpr | K::ForExpr if tree.children(a).last() == Some(child) && tree.kind(child) == K::BlockExpr => return true,
            k if k.is_item() => return false,
            _ => {}
        }
        child = a;
    }
    false
}

/// Whether what `return` at `node` leaves returns `()`: a function by its declared type; a closure or an async block
/// by its declared type, else by whether its body ends with a value other than the one being typed.
fn returns_unit(tree: &SyntaxTree<'_>, node: NodeId) -> Option<bool> {
    let at = tree.range(node);
    let declared = |owner: NodeId| tree.child(owner, K::RetType).map(|r| tree.children(r).next().is_none_or(|t| tree.text(t) == "()"));
    let block_unit = |block: NodeId| match tree.children(block).last() {
        None => true,
        Some(tail) => {
            let r = tree.range(tail);
            (r.start <= at.start && at.end <= r.end) || matches!(tree.kind(tail), K::LetStmt | K::ExprStmt | K::ForExpr | K::WhileExpr) || tree.kind(tail).is_item()
        }
    };
    for a in tree.ancestors(node) {
        match tree.kind(a) {
            K::Fn => return Some(declared(a).unwrap_or(true)),
            K::ClosureExpr => {
                return Some(declared(a).unwrap_or_else(|| match tree.children(a).last() {
                    Some(body) if tree.kind(body) == K::BlockExpr => block_unit(body),
                    Some(body) => tree.range(body) == at,
                    None => true,
                }))
            }
            K::BlockExpr if tree.own_tokens(a).any(|(_, t)| t.kind == TokenKind::Async) => return Some(block_unit(a)),
            k if k.is_item() => return None,
            _ => {}
        }
    }
    None
}

/// rust-analyzer's expression keywords at `place`, in its order (after the path keywords).
fn expression(place: &Place, out: &mut Keywords) {
    let mut kw = |label: &'static str, snippet: &str| {
        let semi = place.incomplete_let && snippet.ends_with('}');
        out.push((label, if semi { format!("{snippet};") } else { snippet.to_string() }));
    };
    if !place.in_block {
        kw("unsafe", "unsafe {\n    $0\n}");
        kw("const", "const {\n    $0\n}");
    }
    kw("match", "match $1 {\n    $0\n}");
    kw("while", "while $1 {\n    $0\n}");
    kw("while let", "while let $1 = $2 {\n    $0\n}");
    kw("loop", "loop {\n    $0\n}");
    if place.in_value {
        kw("if", "if $1 {\n    $2\n} else {\n    $0\n}");
        kw("if let", "if let $1 = $2 {\n    $3\n} else {\n    $0\n}");
    } else {
        kw("if", "if $1 {\n    $0\n}");
        kw("if let", "if let $1 = $2 {\n    $0\n}");
    }
    kw("for", "for $1 in $2 {\n    $0\n}");
    kw("true", "true");
    kw("false", "false");
    if place.in_block {
        kw("letm", "let mut $1 = $0;");
        kw("let", "let $1 = $0;");
    } else if place.in_condition {
        kw("letm", "let mut $1 = $0");
        kw("let", "let $1 = $0");
    }
    if place.after_if {
        kw("else", "else {\n    $0\n}");
        kw("else if", "else if $1 {\n    $0\n}");
    }
    if place.after_amp {
        kw("raw", "raw ");
        kw("mut", "mut ");
    }
    if place.in_loop {
        kw("continue", if place.in_block { "continue;" } else { "continue" });
        kw("break", if place.in_block { "break;" } else { "break" });
    }
    if let Some(unit) = place.returns_unit {
        kw(
            "return",
            match (unit, place.in_block) {
                (true, true) => "return;",
                (true, false) => "return",
                (false, true) => "return $0;",
                (false, false) => "return $0",
            },
        );
    }
    if place.in_block {
        for (label, snippet) in ITEMS {
            kw(label, snippet);
        }
    }
}

/// The modifiers written before the name: a visibility, `async`, `unsafe`, `extern` (with its ABI or not), and any
/// other (`const`, `default`).
#[derive(Debug, Default)]
struct Modifiers {
    vis: bool,
    is_async: bool,
    is_unsafe: bool,
    is_extern: bool,
    other: bool,
}

/// The modifiers right before byte `word_start` of `src`, read from its tokens (comments and spaces skipped).
fn modifiers(tree: &SyntaxTree<'_>, src: &str, word_start: usize) -> Modifiers {
    let tokens = tree.tokens_of(tree.root());
    let end = tokens.partition_point(|t| (t.start as usize) < word_start);
    let sig: Vec<_> = tokens[..end].iter().rev().filter(|t| !t.is_trivia()).take(16).copied().collect();
    let mut m = Modifiers::default();
    let mut k = 0;
    while let Some(t) = sig.get(k) {
        match t.kind {
            TokenKind::Pub => m.vis = true,
            // `pub(crate)`, `pub(in path)`: back to the `(`, then `pub`.
            TokenKind::RParen => match sig[k..].iter().position(|t| t.kind == TokenKind::LParen) {
                Some(open) if sig.get(k + open + 1).is_some_and(|t| t.kind == TokenKind::Pub) => {
                    m.vis = true;
                    k += open + 2;
                    continue;
                }
                _ => break,
            },
            TokenKind::Async => m.is_async = true,
            TokenKind::Unsafe => m.is_unsafe = true,
            TokenKind::Extern => m.is_extern = true,
            // The ABI of `extern "C"`.
            TokenKind::Str if sig.get(k + 1).is_some_and(|t| t.kind == TokenKind::Extern) => {}
            TokenKind::Const => m.other = true,
            TokenKind::Ident if matches!(&src[t.start as usize..t.end as usize], "default" | "safe") => m.other = true,
            _ => break,
        }
        k += 1;
    }
    m
}

/// What holds an item list.
#[derive(Clone, Copy, PartialEq)]
enum Container {
    /// A module or the file.
    Module,
    /// An inherent `impl`.
    Impl,
    /// An `impl Trait for Type`: its items come by the trait's names, no keyword starts one.
    TraitImpl,
    Trait,
    Extern,
}

/// The item list `list` holds items of: the file's, an item list's by what it belongs to, and a block's (`in_block`),
/// which takes the items a module does.
fn container_of(tree: &SyntaxTree<'_>, list: NodeId, in_block: bool) -> Option<Container> {
    match tree.kind(list) {
        K::SourceFile => Some(Container::Module),
        K::BlockExpr if in_block => Some(Container::Module),
        K::ItemList => match tree.parent(list).map(|p| (p, tree.kind(p)))? {
            (_, K::Module) => Some(Container::Module),
            (imp, K::Impl) if tree.own_tokens(imp).any(|(_, t)| t.kind == TokenKind::For) => Some(Container::TraitImpl),
            (_, K::Impl) => Some(Container::Impl),
            (_, K::Trait) => Some(Container::Trait),
            (_, K::ExternBlock) => Some(Container::Extern),
            _ => None,
        },
        _ => None,
    }
}

/// The keywords for a name typed where an item goes, in `container`, after the modifiers `m`.
fn item_list(container: Container, m: &Modifiers, out: &mut Keywords, paths: impl Fn(&mut Keywords)) {
    // The item keywords named in `labels`, in that order.
    let named = |labels: &[&str]| -> Keywords { labels.iter().filter_map(|&l| ITEMS.iter().find(|i| i.0 == l)).map(|&(l, s)| (l, s.to_string())).collect() };
    let vis = || VISIBILITIES.iter().map(|&(l, s)| (l, s.to_string()));
    if m.other || (m.vis && matches!(container, Container::Trait | Container::TraitImpl)) {
        return;
    }
    // An extern block declares functions and statics, with a visibility or `unsafe` before them.
    if container == Container::Extern {
        if !(m.is_async || m.is_extern) {
            let bare = !(m.vis || m.is_unsafe);
            if bare {
                out.extend(vis());
            }
            if !m.is_unsafe {
                out.push(("unsafe", "unsafe $0".into()));
            }
            out.extend([("fn", "fn $1($2);"), ("static", "static $1: $2;")].map(|(l, s)| (l, s.to_string())));
            if bare {
                paths(out);
            }
        }
        return;
    }
    // After `extern "C"` a function follows; rust-analyzer goes on with the items of a module there, `extern` itself
    // excepted, which is kept where nothing comes before `extern`.
    if m.is_extern {
        if container == Container::Module && !(m.vis || m.is_async || m.is_unsafe) {
            out.extend(vis());
            out.extend(ITEMS.iter().filter(|(l, _)| *l != "extern").map(|&(l, s)| (l, s.to_string())));
        } else {
            out.extend(named(&["fn"]));
        }
        return;
    }
    if m.is_async {
        out.extend(named(if m.is_unsafe { &["fn"] } else { &["unsafe", "fn"] }));
        return;
    }
    if m.is_unsafe {
        let mut labels = vec!["async", "fn"];
        if container == Container::Module {
            labels.extend(["trait", "impl", "impl for", "extern"].into_iter().filter(|l| !(m.vis && l.starts_with("impl"))));
        }
        out.extend(named(&labels));
        return;
    }
    match container {
        Container::Module if m.vis => out.extend(named(&["enum", "mod", "static", "struct", "trait", "union", "use", "extern", "type", "fn", "unsafe", "const", "async"])),
        Container::Module => {
            out.extend(vis());
            out.extend(ITEMS.iter().map(|&(l, s)| (l, s.to_string())));
        }
        Container::Impl if m.vis => out.extend(named(&["fn", "unsafe", "const", "async"])),
        Container::Impl => {
            out.extend(vis());
            out.extend(named(&["fn", "unsafe", "const", "async"]));
        }
        Container::Trait => out.extend(named(&["type", "fn", "unsafe", "const", "async"])),
        Container::Extern | Container::TraitImpl => {}
    }
    if !m.vis {
        paths(out);
    }
}

#[cfg(test)]
#[path = "tests/completion_keywords_tests.rs"]
mod tests;
