/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `ridx/expandMacro` (prod-code, m=20257): the `macro_rules!` call around the cursor and its expansion as source,
//! fully expanded, or `None` wherever ridx cannot tell the expansion is the one the compiler makes.

use super::action_inline_macro::crate_prefix;
use super::action_inline_macro_text::{rejoin_punctuation, tidy_spacing};
use super::action_parse::{line_starts_of, mask_comments_and_strings};
use ridx_format::{DefKind, WorkspaceIndex};
use ridx_syntax::name_res::mbe_parse::MacroRulesDef;
use ridx_syntax::{SyntaxKind as K, SyntaxTree, Token, TokenKind as T};

/// Whether the delimiters of `toks` nest as they open, every one closed by its own kind (`{[(])}` is no token tree:
/// review of 29b77abe).
fn balanced(toks: &[Token]) -> bool {
    let mut stack = Vec::new();
    for t in toks {
        match t.kind {
            T::LParen | T::LBracket | T::LBrace => stack.push(t.kind),
            T::RParen | T::RBracket | T::RBrace => {
                let open = match t.kind {
                    T::RParen => T::LParen,
                    T::RBracket => T::LBracket,
                    _ => T::LBrace,
                };
                if stack.pop() != Some(open) {
                    return false;
                }
            }
            _ => {}
        }
    }
    stack.is_empty()
}

/// Which fragments the matchers of a definition declare, for whether its expansion as text groups as the compiler's.
#[derive(Debug, PartialEq, Eq)]
enum Fragments {
    /// Token trees, identifiers and lifetimes only: the text renders them as the compiler groups them.
    Faithful,
    /// `expr`, `ty`, `path` or `literal` fragments besides those, which the compiler keeps whole wherever they are
    /// spliced: faithful for arguments that are one operand, a name or a path already (`N`, `A`, `u8`), not for
    /// `1 + 2`, `-2i32` (which `$x.abs()` takes whole: review of 29b77abe) or `dyn A + B`.
    Grouped,
    /// Another fragment (`pat`, `stmt`, `block`, `item`, `meta`, `vis`).
    Other,
}

/// The [`Fragments`] of the definition `def` (its braces included). Only the matchers are read, a transcriber's
/// `$x: u32` or `$t::MAX` being no fragment.
fn fragments_faithful(def: &str) -> Fragments {
    let toks: Vec<_> = ridx_syntax::lex(def).into_iter().filter(|t| !t.is_trivia()).collect();
    let txt = |i: usize| toks.get(i).map_or("", |t| t.text(def));
    let (mut depth, mut group, mut in_matcher) = (0i32, 0usize, false);
    let mut found = Fragments::Faithful;
    for i in 0..toks.len() {
        match txt(i) {
            "(" | "[" | "{" => {
                depth += 1;
                // Inside the definition's braces, its groups alternate: matcher, transcriber.
                if depth == 2 {
                    in_matcher = group % 2 == 0;
                    group += 1;
                }
            }
            ")" | "]" | "}" => depth -= 1,
            "$" if in_matcher && depth >= 2 && txt(i + 2) == ":" => match txt(i + 3) {
                "tt" | "ident" | "lifetime" => {}
                "expr" | "ty" | "path" | "literal" => found = Fragments::Grouped,
                _ => return Fragments::Other,
            },
            _ => {}
        }
    }
    found
}

/// The body of the one `macro_rules! name` of `text` declared at the compiler's 1-based `line` and `col`: where its
/// item, its `macro_rules` or its name starts (a name may be on a later line: review of ced3cb20).
fn declared_at(text: &str, line: u32, col: u32, name: &str) -> Option<String> {
    let at = super::action_struct_conv_index::line_col_to_byte(text, &line_starts_of(text), line, col)?;
    let tree = ridx_syntax::parse(text);
    let found: Vec<_> = tree
        .descendants(tree.root())
        .filter(|&d| tree.kind(d) == K::MacroRules)
        .filter(|&d| {
            let n = tree.child(d, K::Name);
            n.is_some_and(|n| ridx_syntax::sema_fn::norm_ident(tree.text(n)) == ridx_syntax::sema_fn::norm_ident(name))
                && (tree.range(d).start == at
                    || n.is_some_and(|n| tree.range(n).start == at)
                    || tree.tokens_of(d).iter().any(|t| t.start as usize == at && t.text(text) == "macro_rules"))
        })
        .collect();
    let [d] = found.as_slice() else { return None };
    Some(tree.text(tree.child(*d, K::TokenTree)?).to_string())
}

/// The definition the call named `name` at `name_at` resolves to: the index's own edge, when the index read this very
/// text (an edge of an older text is not this call's: review of 29b77abe), by the target's own name (a re-export's
/// differs); else, for an unqualified call, a `macro_rules!` of that name at the top of this file before it, which
/// is in scope there; nothing else (a same-named macro elsewhere is not known to be visible).
///
/// With a buffer `edited` (unsaved, or not as indexed) the index's edge is not taken: the definition it names is read
/// from disk, and an edit anywhere may hold another one, or bring another into scope. The file's own definition before
/// the call still answers, from this buffer's text: nothing outside the file comes between them (issue #41).
#[allow(clippy::too_many_arguments)]
fn definition(doc: &str, tree: &SyntaxTree<'_>, file: &str, name_at: usize, name: &str, qualified: bool, ws: &WorkspaceIndex, edited: bool) -> Option<(String, Option<String>)> {
    let starts = line_starts_of(doc);
    let current = !edited && ws.source_hash_for_file(file) == Some(ridx_format::normalized_source_hash(doc.as_bytes()));
    let (line, col) = super::action_struct_conv_index::byte_to_line_col(doc, &starts, name_at);
    if current {
        if let Some(r) = ws.find_direct_references_at(file, line, col).filter(|r| r.target_kind == DefKind::Macro) {
            // The definition's file must be the text its own unit read, the one whose coordinates the edge gives (another
            // unit may have read a newer text of it: review of ced3cb20).
            let t = r.target_reader_idx?;
            let path = r.target_resolved_path();
            if path.to_string_lossy().contains("/library/") {
                return None;
            }
            let text = std::fs::read_to_string(&path).ok()?;
            let tr = &ws.readers()[t];
            let want = ridx_format::canonicalize_best_effort(&path);
            let mut hashes: Vec<u64> = (0..tr.files_count())
                .filter(|&id| super::safe_delete_fresh::resolve(ws, t, tr.get_file(id)).is_some_and(|p| ridx_format::canonicalize_best_effort(&p) == want))
                .map(|id| tr.file_source_hash(id))
                .collect();
            hashes.sort_unstable();
            hashes.dedup();
            if hashes != [ridx_format::normalized_source_hash(text.as_bytes())] {
                return None;
            }
            let body = declared_at(&text, r.target_line, r.target_col, r.target_symbol)?;
            let own = ws.reader_indices_for_file(file).first().map(|&i| ws.readers()[i].crate_name().replace('-', "_"));
            let def_crate = tr.crate_name().replace('-', "_");
            return Some((body, (own.as_deref() != Some(def_crate.as_str())).then_some(def_crate)));
        }
    }
    // Unqualified, and in a file where nothing but its own `macro_rules!` may bind a macro before the call: a
    // `#[macro_use]` module, an attribute macro, another macro's expansion may each bring another of that name into
    // textual scope (review of ced3cb20).
    let other_call = tree.descendants(tree.root()).filter(|&d| tree.kind(d) == K::MacroCall && tree.range(d).start < name_at && !tree.range(d).contains(&name_at)).any(|d| {
        let toks: Vec<_> = tree.tokens_of(d).iter().filter(|t| !t.is_trivia()).collect();
        let bare = toks.len() >= 2 && toks[1].kind == T::Bang && toks[0].kind == T::Ident;
        // Where an expansion's `macro_rules!` stays in scope: an item's place, or a statement's in a block around the call.
        let binds = match tree.parent(d).map(|p| (p, tree.kind(p))) {
            Some((_, K::SourceFile | K::ItemList | K::Module)) => true,
            Some((p, K::BlockExpr | K::ExprStmt)) => {
                std::iter::once(p).chain(tree.ancestors(p)).find(|&b| tree.kind(b) == K::BlockExpr).is_some_and(|b| tree.range(b).contains(&name_at))
            }
            _ => false,
        };
        binds && !(bare && super::assist_locals::STD_STATEMENT_MACROS.contains(&toks[0].text(doc))) && !tree.ancestors(d).any(|a| tree.kind(a) == K::MacroRules)
    });
    let macro_use = tree.tokens.iter().any(|t| matches!(t.kind, T::Ident | T::RawIdent) && ridx_syntax::sema_fn::norm_ident(t.text(doc)) == "macro_use");
    if qualified || other_call || macro_use || super::assist_locals::macro_attribute(tree, &|_| false) {
        return None;
    }
    // The definition textual scope gives the call, as the compiler takes it: of the file's definitions of that name, the
    // last one before the call whose scope (the file, an inline module's items, a block) holds the call. One in a block
    // shadows the module's from there on; one in a block or a module the call is not in is not seen (issue #41). A
    // `cfg` on any of them may compile one out, which the text does not tell (review of b40e1834): nothing then.
    let same_name: Vec<_> = tree
        .descendants(tree.root())
        .filter(|&c| tree.kind(c) == K::MacroRules)
        .filter(|&c| tree.child(c, K::Name).is_some_and(|n| ridx_syntax::sema_fn::norm_ident(tree.text(n)) == name))
        .collect();
    let gated = |def: ridx_syntax::NodeId| {
        let own = tree
            .children(def)
            .filter(|&c| tree.kind(c) == K::Attr)
            .any(|a| tree.tokens_of(a).iter().any(|t| matches!(ridx_syntax::sema_fn::norm_ident(t.text(doc)), "cfg" | "cfg_attr")));
        own || attributes_before(doc, tree.range(def).start).iter().any(|a| matches!(a.split(|c: char| !(c.is_alphanumeric() || c == '_')).next(), Some("cfg" | "cfg_attr")))
    };
    if same_name.iter().any(|&d| gated(d)) {
        return None;
    }
    let in_scope = |def: ridx_syntax::NodeId| {
        let scope = tree.ancestors(def).find(|&a| matches!(tree.kind(a), K::SourceFile | K::ItemList | K::BlockExpr));
        tree.range(def).end <= name_at && scope.is_some_and(|s| s == tree.root() || tree.range(s).contains(&name_at))
    };
    let def = same_name.into_iter().filter(|&d| in_scope(d)).max_by_key(|&d| tree.range(d).start)?;
    let body = tree.child(def, K::TokenTree)?;
    Some((tree.text(body).to_string(), None))
}

/// The outer attributes written right before byte `at` of `doc` (`#[cfg(any())]` before a statement's `macro_rules!`,
/// which the tree may hold outside the definition's node), each as its content (`cfg(any())`), nearest first.
fn attributes_before(doc: &str, at: usize) -> Vec<String> {
    let masked = mask_comments_and_strings(doc);
    let mut out = Vec::new();
    let mut end = masked[..at].trim_end().len();
    while masked[..end].ends_with(']') {
        let b = masked.as_bytes();
        let mut depth = 0i32;
        let mut open = None;
        for i in (0..end).rev() {
            match b[i] {
                b']' => depth += 1,
                b'[' => {
                    depth -= 1;
                    if depth == 0 {
                        open = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        // `#` and `[` may have trivia between them (`# [cfg(any())]`: review of efa9c5e3).
        let Some(hash) = open.and_then(|o| masked[..o].trim_end().strip_suffix('#').map(str::len)) else { break };
        let open = open.unwrap_or_default();
        // Its content with comments blanked, so its first word is the attribute's name (`#[ /* c */ cfg(..)]`).
        out.push(masked[open + 1..end - 1].trim().to_string());
        end = masked[..hash].trim_end().len();
    }
    out
}

/// The name of the `macro_rules!` macro called around `cursor` and its expansion as source: fully expanded, so `None`
/// when it calls a macro again, and for a macro ridx does not expand (the standard library's, a proc macro).
pub fn expand_macro_at(doc: &str, file: &str, cursor: usize, ws: &WorkspaceIndex, edited: bool) -> Option<(String, String)> {
    let masked = mask_comments_and_strings(doc);
    // The call around the cursor as the syntax tree has it: trivia before the `!`, a name beyond ASCII (review of
    // d2cb318a).
    let tree = ridx_syntax::parse(doc);
    let c = tree.covering(cursor);
    let mc = std::iter::once(c).chain(tree.ancestors(c)).find(|&n| tree.kind(n) == K::MacroCall)?;
    let toks: Vec<_> = tree.tokens_of(mc).iter().filter(|t| !t.is_trivia()).copied().collect();
    let bang = toks.iter().position(|t| t.kind == T::Bang)?;
    let name_at = toks[..bang].iter().rposition(|t| matches!(t.kind, T::Ident | T::RawIdent))?;
    let name_tok = toks[name_at];
    let tt = tree.child(mc, K::TokenTree)?;
    // Delimited arguments, closed by the delimiter that opened them and nested as they open: the parser's recovery
    // makes a token tree of `id!(12` and of `{[(])}` too (reviews of 94c450dc and 29b77abe).
    let tt_toks: Vec<_> = tree.tokens_of(tt).iter().filter(|t| !t.is_trivia()).copied().collect();
    let closed = match (tt_toks.first(), tt_toks.last()) {
        (Some(o), Some(c)) if tt_toks.len() >= 2 => matches!((o.kind, c.kind), (T::LParen, T::RParen) | (T::LBracket, T::RBracket) | (T::LBrace, T::RBrace)),
        _ => false,
    };
    if !closed || !balanced(&tt_toks) {
        return None;
    }
    let (open, close) = (tt_toks[0].start as usize, tt_toks[tt_toks.len() - 1].end as usize);
    let name = &doc[name_tok.start as usize..name_tok.end as usize];
    if name == "macro_rules" || cursor > close {
        return None;
    }
    let (def_text, def_crate) = definition(doc, &tree, file, name_tok.start as usize, ridx_syntax::sema_fn::norm_ident(name), name_at > 0, ws, edited)?;
    let def = MacroRulesDef::parse_body(&def_text)?;
    let mut blocks: Vec<Vec<String>> = Vec::new();
    match fragments_faithful(&def_text) {
        Fragments::Faithful => {}
        // An `expr` (`ty`, `path`, `literal`) fragment keeps its argument whole (`$x + 10` of `1 + 2` is `(1 + 2) + 10`),
        // which the text keeps only for an argument that is whole already (issue #41): each one the matcher binds, its
        // own delimiters stripped (`(($x:expr))` of `((1 + 2))` binds `1 + 2`: ocr review of 497ad33f).
        // A block (`const { 7 }`) is one operand too, unless the expansion opens with it (below: prod-code #49).
        Fragments::Grouped => {
            let bound = def.bound_fragments(&doc[open + 1..close - 1])?;
            for (_, text) in bound.iter().filter(|(grouped, _)| *grouped) {
                let masked = mask_comments_and_strings(text);
                let trimmed = masked.trim();
                if trimmed.is_empty() || super::action_inline_macro_text::is_atomic(trimmed) {
                    continue;
                }
                if !is_block(trimmed) {
                    return None;
                }
                blocks.push(significant(text));
            }
        }
        _ => return None,
    }
    // The path as its significant tokens spell it (`crate /* c */ ::m!` is `crate::`: review of 94c450dc).
    let call_path: String = toks[..name_at].iter().map(|t| t.text(doc)).collect();
    let prefix = crate_prefix(ws, file, &masked, &call_path, def_crate.as_deref())?;
    let expansion = tidy_spacing(&rejoin_punctuation(&def.expand(&doc[open + 1..close - 1], &prefix)?)).trim().to_string();
    // Fully expanded: no call `name!(..)` left, `r#name!` included; `a != b` is none.
    let toks: Vec<_> = ridx_syntax::lex(&expansion).into_iter().filter(|t| !t.is_trivia()).collect();
    let calls_again = toks.windows(3).any(|w| matches!(w[0].kind, T::Ident | T::RawIdent) && w[1].kind == T::Bang && matches!(w[2].kind, T::LParen | T::LBracket | T::LBrace));
    // A block fragment that opens the expansion with more after it ends a statement where the call is one: `{ 7 } + 1`
    // is not `m!({ 7 })` (ocr reviews of the #49 fix). A transcriber's own block statements are not fragments.
    let spelled: Vec<String> = toks.iter().map(|t| t.text(&expansion).to_string()).collect();
    let block_then_more = blocks.iter().any(|b| spelled.len() > b.len() && spelled[..b.len()] == b[..]);
    (!expansion.is_empty() && !calls_again && !block_then_more).then(|| (name.to_string(), expansion))
}

/// Whether `expr` is one block expression: `{ … }`, or `const`, `unsafe`, `async` (`move`) before one.
fn is_block(expr: &str) -> bool {
    let toks = significant(expr);
    let start = toks.iter().position(|t| !matches!(t.as_str(), "const" | "unsafe" | "async" | "move")).unwrap_or(toks.len());
    if start > 2 || toks.get(start).map(String::as_str) != Some("{") {
        return false;
    }
    let mut depth = 0i32;
    toks[start..].iter().position(|t| {
        depth += i32::from(matches!(t.as_str(), "{" | "(" | "[")) - i32::from(matches!(t.as_str(), "}" | ")" | "]"));
        depth == 0
    }) == Some(toks.len() - start - 1)
}

/// The significant tokens of `text`, as spelled.
fn significant(text: &str) -> Vec<String> {
    ridx_syntax::lex(text).into_iter().filter(|t| !t.is_trivia()).map(|t| t.text(text).to_string()).collect()
}
