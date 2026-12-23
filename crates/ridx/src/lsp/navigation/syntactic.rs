/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Definitions the compiler's index cannot give, found in the file's syntax tree: the construct a control-flow
//! keyword belongs to (`return` → its function, `break` → its loop), a label or lifetime, a `mod foo;` declaration's
//! file, and a macro call's `macro_rules!` (the index records no reference at a call site: it is expanded away).
//! Before these, a keyword asked the index, which answered with what `for` desugars to (`IntoIterator::into_iter`,
//! `Some`) for any spot in a loop's body.

use super::symbol_place::Asked;
use crate::lsp::editing::cargo_meta::edition_year;
use crate::overlay::OverlayManager;
use ridx_format::raw_names::{is_name_in, of_token};
use ridx_syntax::{parse, SyntaxKind as K, SyntaxTree, TokenKind as T};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Where a definition found from the syntax lies.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A byte range of the same file.
    Here(Range<usize>),
    /// A whole file (a module's).
    File(PathBuf),
    /// A macro named so, not defined in this file before the call: the one the index resolves the call to, else the
    /// one a `use` of the file at these byte offsets imports, else one of that name in the index, of the crate the
    /// call's path names (`qualifier`, `dep::m` of `dep::m::mac!`) when it names one.
    Macro { name: String, use_sites: Vec<usize>, qualifier: Option<String> },
    /// Item `member` of what the name at byte `anchor` of this file resolves to in the index (a trait's item, from its
    /// implementation's).
    Member { anchor: usize, member: String, kinds: &'static [ridx_format::DefKind] },
    /// The token is one the syntax answers for, with nothing to go to: the index must not answer instead.
    Nothing,
}

/// The name a path is known by: its last segment outside generic arguments (`Foo` of `crate::m::Foo<T>`, `Assoc` of
/// `<T as B>::Assoc`, `Self` of `Self`).
fn type_name(tree: &SyntaxTree, ty: ridx_syntax::NodeId) -> Option<Range<usize>> {
    let mut depth = 0u32;
    let mut last = None;
    for t in tree.tokens_of(ty) {
        match t.kind {
            T::Lt => depth += 1,
            T::Gt => depth = depth.saturating_sub(1),
            T::Ident | T::RawIdent | T::SelfType if depth == 0 => last = Some(t.range()),
            _ => {}
        }
    }
    last
}

/// The type children of an `impl` header: `[trait, self type]` with `for`, else `[self type]`.
fn impl_types(tree: &SyntaxTree, imp: ridx_syntax::NodeId) -> Vec<ridx_syntax::NodeId> {
    tree.children(imp).filter(|&c| !matches!(tree.kind(c), K::GenericParamList | K::WhereClause | K::ItemList | K::Attr | K::Visibility)).collect()
}

/// `Foo { x }` or `Foo { x } = …`: for a field written as its own binding, the name the record's path ends with and
/// the field's name.
pub(crate) fn shorthand(text: &str, offset: usize) -> Option<(usize, String)> {
    let tree = parse(text);
    let i = token_index(&tree, offset)?;
    let tok = tree.tokens[i];
    if !matches!(tok.kind, T::Ident | T::RawIdent) {
        return None;
    }
    let node = tree.covering(tok.start as usize);
    let field = std::iter::once(node).chain(tree.ancestors(node)).find(|&a| matches!(tree.kind(a), K::RecordExprField | K::RecordPatField))?;
    if tree.own_tokens(field).any(|(_, t)| t.kind == T::Colon) || tree.descendants(field).any(|d| tree.kind(d) == K::IdentPat && tree.text(d).contains(':')) {
        return None;
    }
    let record = tree.ancestors(field).find(|&a| matches!(tree.kind(a), K::RecordExpr | K::RecordPat))?;
    let path = tree.child(record, K::Path)?;
    Some((type_name(&tree, path)?.start, of_token(tok.text(text)).to_string()))
}

/// The token a request at byte `offset` is about: the one under it, or the name or keyword ending right at it (a caret
/// just past `spam` in `foo.spam;`), as rust-analyzer picks the token left of a caret.
pub(crate) fn token_index(tree: &SyntaxTree, offset: usize) -> Option<usize> {
    let toks = &tree.tokens;
    let at = toks.partition_point(|t| (t.end as usize) <= offset);
    let wordy = |k: T| matches!(k, T::Ident | T::RawIdent | T::Lifetime) || is_keyword(k);
    let under = toks.get(at).filter(|t| (t.start as usize) <= offset);
    let before = at.checked_sub(1).filter(|&i| toks[i].end as usize == offset);
    match (under, before) {
        (Some(t), Some(b)) if !wordy(t.kind) && wordy(toks[b].kind) => Some(b),
        (Some(t), _) if !t.is_trivia() => Some(at),
        // Past the last token before a space or the line's end (`=>| {}`).
        (_, Some(b)) if !toks[b].is_trivia() => Some(b),
        _ => None,
    }
}

fn is_keyword(k: T) -> bool {
    (k as u8) >= (T::As as u8) && (k as u8) <= (T::Underscore as u8)
}

/// The definition at byte `offset` of `text` (the file `file`) that the syntax tree gives, if the token there is one
/// the syntax answers for.
pub(crate) fn definition(file: &Path, text: &str, offset: usize) -> Option<Target> {
    let tree = parse(text);
    let i = token_index(&tree, offset)?;
    let tok = tree.tokens[i];
    let node = tree.covering(tok.start as usize);
    let up = || std::iter::once(node).chain(tree.ancestors(node));
    let first_tok = |id| tree.tokens_of(id).iter().find(|t| !t.is_trivia()).map(|t| t.range());
    let kw_of = |id, kind: T| tree.tokens_of(id).iter().find(|t| t.kind == kind).map(|t| t.range());
    let next_sig = || tree.tokens[i + 1..].iter().find(|t| !t.is_trivia()).copied();
    match tok.kind {
        T::Return | T::Question => {
            let f = up().find(|&a| matches!(tree.kind(a), K::Fn | K::ClosureExpr))?;
            Some(match tree.kind(f) {
                K::Fn => kw_of(f, T::Fn).map_or(Target::Nothing, Target::Here),
                _ => first_tok(f).map_or(Target::Nothing, Target::Here),
            })
        }
        T::Break | T::Continue => match next_sig().filter(|t| t.kind == T::Lifetime) {
            Some(label) => Some(label_target(&tree, node, label.text(text), true).unwrap_or(Target::Nothing)),
            None => {
                let l = up().take_while(|&a| !matches!(tree.kind(a), K::Fn | K::ClosureExpr)).find(|&a| matches!(tree.kind(a), K::LoopExpr | K::WhileExpr | K::ForExpr))?;
                Some(loop_keyword(&tree, l).map_or(Target::Nothing, Target::Here))
            }
        },
        T::Lifetime => {
            let name = tok.text(text);
            let prev = tree.tokens[..i].iter().rev().find(|t| !t.is_trivia()).map(|t| t.kind);
            if matches!(prev, Some(T::Break | T::Continue)) {
                return Some(label_target(&tree, node, name, false).unwrap_or(Target::Nothing));
            }
            if up().any(|a| matches!(tree.kind(a), K::Label | K::LifetimeParam)) {
                return Some(Target::Here(tok.range()));
            }
            // A lifetime used in a signature: the innermost generic parameter of that name.
            let params = up().filter_map(|a| tree.child(a, K::GenericParamList)).find_map(|gl| {
                tree.children(gl)
                    .filter(|&p| tree.kind(p) == K::LifetimeParam)
                    .find_map(|p| tree.tokens_of(p).iter().find(|t| t.kind == T::Lifetime && t.text(text) == name).map(|t| t.range()))
            });
            Some(params.map_or(Target::Nothing, Target::Here))
        }
        T::For | T::While | T::Loop | T::Fn | T::Match => Some(Target::Here(tok.range())),
        T::If => {
            // `else if` belongs to the chain's first `if`.
            let mut top = up().find(|&a| tree.kind(a) == K::IfExpr)?;
            while let Some(p) = tree.parent(top).filter(|&p| tree.kind(p) == K::IfExpr) {
                top = p;
            }
            Some(kw_of(top, T::If).map_or(Target::Nothing, Target::Here))
        }
        // A match arm's `=>` (lexed `=` `>`), from either half.
        T::Eq if next_sig().is_some_and(|t| t.kind == T::Gt && t.start == tok.end) && up().any(|a| tree.kind(a) == K::MatchArm) => {
            Some(Target::Here(tok.start as usize..tok.end as usize + 1))
        }
        T::Gt if i > 0 && tree.tokens[i - 1].kind == T::Eq && tree.tokens[i - 1].end == tok.start && up().any(|a| tree.kind(a) == K::MatchArm) => {
            Some(Target::Here(tree.tokens[i - 1].start as usize..tok.end as usize))
        }
        T::SelfKw if up().any(|a| tree.kind(a) == K::SelfParam) => Some(Target::Here(tok.range())),
        // `Self` is the index's (it records the type itself, in any file): see `self_type` for when it has none.
        T::Ident | T::RawIdent => ident_target(file, text, &tree, i, node),
        T::Async | T::Await | T::Dyn if is_name_in(tok.text(text), || edition_year(file)) => None,
        k if is_keyword(k) && !matches!(k, T::SelfKw | T::SelfType | T::Crate | T::Super) => Some(Target::Nothing),
        _ => None,
    }
}

/// The `for`, `while` or `loop` keyword of loop `l`.
fn loop_keyword(tree: &SyntaxTree, l: ridx_syntax::NodeId) -> Option<Range<usize>> {
    tree.own_tokens(l).map(|(_, t)| t).find(|t| matches!(t.kind, T::For | T::While | T::Loop)).map(|t| t.range())
}

/// The construct label `name` names, from inside it: from `break`/`continue` (`keyword`) its loop's keyword, from the
/// label itself the label; a labelled block has only its label. A macro's body is a token tree: the label is looked
/// up by its text among the enclosing labels.
fn label_target(tree: &SyntaxTree, node: ridx_syntax::NodeId, name: &str, keyword: bool) -> Option<Target> {
    let src = tree.src;
    std::iter::once(node).chain(tree.ancestors(node)).take_while(|&a| !matches!(tree.kind(a), K::Fn | K::ClosureExpr)).find_map(|a| {
        let label = tree.child(a, K::Label)?;
        let lt = tree.tokens_of(label).iter().find(|t| t.kind == T::Lifetime && t.text(src) == name)?;
        Some(Target::Here(loop_keyword(tree, a).filter(|_| keyword).unwrap_or(lt.range())))
    })
}

/// On the name of an item of `impl Trait for T` (`node`, named `name`): the trait's item of that name and kind, under
/// `Some` (`Some(None)` when the impl names no type). Methods only `with_fns`: their declaration is the trait's, their
/// definition their own.
fn impl_member(tree: &SyntaxTree, node: ridx_syntax::NodeId, name: &str, with_fns: bool) -> Option<Option<Target>> {
    if tree.kind(node) != K::Name {
        return None;
    }
    let item = tree.parent(node).filter(|&p| matches!(tree.kind(p), K::Const | K::TypeAlias) || (with_fns && tree.kind(p) == K::Fn))?;
    let imp = tree.parent(item).filter(|&l| tree.kind(l) == K::ItemList).and_then(|l| tree.parent(l)).filter(|&i| tree.kind(i) == K::Impl)?;
    if !tree.own_tokens(imp).any(|(_, t)| t.kind == T::For) {
        return None;
    }
    use ridx_format::DefKind as D;
    let Some(anchor) = impl_types(tree, imp).first().and_then(|&t| type_name(tree, t)) else { return Some(None) };
    // A trait may hold `type A` and `const A`: the item of the same kind.
    let kinds: &'static [D] = match tree.kind(item) {
        K::Fn => &[D::AssocFn, D::Fn],
        K::Const => &[D::AssocConst, D::Const],
        _ => &[D::AssocTy, D::TyAlias],
    };
    Some(Some(Target::Member { anchor: anchor.start, member: name.to_string(), kinds }))
}

/// The trait's declaration of the item of a trait impl named at LSP position (`line`, `character`) of `file`, methods
/// included, for a declaration the index cannot answer (an item added since the last index): review of PR #37.
pub(crate) fn trait_member_declaration(
    file: &str,
    overlays: &OverlayManager,
    line: u32,
    character: u32,
    ws: Option<&ridx_format::WorkspaceIndex>,
    conv: &mut crate::lsp::protocol::PositionConverter,
) -> Option<serde_json::Value> {
    let disk;
    let text = match overlays.get(file) {
        Some(o) => o.text.as_str(),
        None => {
            disk = std::fs::read_to_string(file).ok()?;
            &disk
        }
    };
    let offset = byte_offset(text, line, character)?;
    let tree = parse(text);
    let i = token_index(&tree, offset)?;
    let node = tree.covering(tree.tokens[i].start as usize);
    let name = of_token(tree.tokens[i].text(text));
    match impl_member(&tree, node, name, true)?? {
        Target::Member { anchor, member, kinds } => Asked { file, text, overlays, ws: ws? }.member_place(anchor, &member, kinds, conv),
        _ => None,
    }
}

/// A name the syntax resolves: a `mod foo;`'s file, a macro call's `macro_rules!`.
fn ident_target(file: &Path, text: &str, tree: &SyntaxTree, i: usize, node: ridx_syntax::NodeId) -> Option<Target> {
    let tok = tree.tokens[i];
    let name = of_token(tok.text(text));
    let next = tree.tokens[i + 1..].iter().find(|t| !t.is_trivia()).copied();
    // `mod foo;`: the file of the module.
    if tree.kind(node) == K::Name && tree.parent(node).is_some_and(|m| tree.kind(m) == K::Module && tree.child(m, K::ItemList).is_none()) {
        return module_file(file, name.trim_start_matches("r#")).map(Target::File);
    }
    // The name of a constant or type of `impl Trait for T`: the trait's declaration of it, as rust-analyzer goes. A
    // method is its own definition there, as in rust-analyzer: `fn drop` of `impl Drop for Example` went to
    // `core::ops::Drop::drop` (issue #35).
    if let Some(member) = impl_member(tree, node, name, false) {
        return member;
    }
    let in_macro_path = std::iter::once(node)
        .chain(tree.ancestors(node))
        .take_while(|&a| matches!(tree.kind(a), K::Path | K::PathSegment | K::Name | K::MacroCall))
        .any(|a| tree.kind(a) == K::MacroCall);
    // A name inside `#[macro_use(…)]`'s parentheses, not `macro_use` itself nor another attribute's word.
    let in_macro_use = std::iter::once(node).chain(tree.ancestors(node)).find(|&a| tree.kind(a) == K::Attr).is_some_and(|attr| {
        let toks: Vec<_> = tree.tokens_of(attr).iter().filter(|t| !t.is_trivia()).copied().collect();
        toks.windows(2).enumerate().any(|(k, w)| {
            w[0].text(text) == "macro_use"
                && w[1].kind == T::LParen
                && toks[k + 2..].iter().position(|t| t.kind == T::RParen).is_some_and(|close| w[1].end <= tok.start && tok.end <= toks[k + 2 + close].start)
        })
    });
    if !(next.is_some_and(|t| t.kind == T::Bang) && in_macro_path || in_macro_use) {
        return None;
    }
    // A path (`m::mac!`) names a macro elsewhere; a bare name, one in textual scope first: a `macro_rules!` above the
    // call in a module or block enclosing it (review of 2bca7861: one in a sibling `mod` or below the call was taken).
    let path = tree.covering_of(tok.start as usize, K::MacroCall).and_then(|c| tree.child(c, K::Path));
    let qualifier = path.map(|p| tree.text(p)).and_then(|p| p.rsplit_once("::")).map(|(q, _)| q.trim().to_string());
    if !in_macro_use && qualifier.is_none() {
        let in_scope = tree
            .descendants(tree.root())
            .filter(|&d| tree.kind(d) == K::MacroRules && tree.range(d).end <= tok.start as usize)
            .filter(|&d| tree.parent(d).is_some_and(|s| tree.range(s).contains(&(tok.start as usize)) || s == tree.root()))
            .filter_map(|d| tree.child(d, K::Name))
            .filter(|&n| of_token(tree.text(n)) == name)
            .map(|n| tree.range(n))
            .last();
        if let Some(r) = in_scope {
            return Some(Target::Here(r));
        }
    }
    let use_sites = tree
        .descendants(tree.root())
        .filter(|&d| tree.kind(d) == K::Use)
        .flat_map(|u| tree.tokens_of(u))
        .filter(|t| matches!(t.kind, T::Ident | T::RawIdent) && of_token(t.text(text)) == name)
        .map(|t| t.start as usize)
        .collect();
    Some(Target::Macro { name: name.to_string(), use_sites, qualifier })
}

/// The file of `mod name;` declared in `file`: `name.rs` or `name/mod.rs` beside a crate root or `mod.rs`, else in
/// the directory named after `file`.
pub(crate) fn module_file(file: &Path, name: &str) -> Option<PathBuf> {
    let dir = file.parent()?;
    let stem = file.file_stem()?.to_str()?;
    let base = if matches!(stem, "mod" | "lib" | "main") { dir.to_path_buf() } else { dir.join(stem) };
    [base.join(format!("{name}.rs")), base.join(name).join("mod.rs")].into_iter().find(|p| p.is_file())
}

/// The definition response for LSP position (`line`, `character`) of `file` (`text`, else read from disk) when the
/// syntax answers for the token there: `Some(null)` for a keyword with nothing to go to, `None` when the index and
/// the other steps decide.
pub(crate) fn answer(
    file: &str,
    overlays: &OverlayManager,
    line: u32,
    character: u32,
    ws: Option<&ridx_format::WorkspaceIndex>,
    conv: &mut crate::lsp::protocol::PositionConverter,
) -> Option<serde_json::Value> {
    use crate::lsp::protocol::path_to_uri;
    use serde_json::{json, Value};
    let disk;
    let text = match overlays.get(file) {
        Some(o) => o.text.as_str(),
        None => {
            disk = std::fs::read_to_string(file).ok()?;
            &disk
        }
    };
    let offset = byte_offset(text, line, character)?;
    let loc = |uri: String, s: (u32, u32), e: (u32, u32)| json!({ "uri": uri, "range": { "start": { "line": s.0, "character": s.1 }, "end": { "line": e.0, "character": e.1 } } });
    match definition(Path::new(file), text, offset)? {
        Target::Here(r) => Some(loc(path_to_uri(file), position(text, r.start), position(text, r.end))),
        Target::File(p) => Some(loc(path_to_uri(&p.to_string_lossy()), (0, 0), (0, 0))),
        Target::Nothing => Some(Value::Null),
        Target::Member { anchor, member, kinds } => Asked { file, text, overlays, ws: ws? }.member_place(anchor, &member, kinds, conv),
        Target::Macro { name, use_sites, qualifier } => {
            Asked { file, text, overlays, ws: ws? }.macro_place(&name, std::iter::once(offset).chain(use_sites), qualifier.as_deref(), conv)
        }
    }
}

/// The definition of `Self` at LSP position (`line`, `character`) when the index has none (a dirty buffer, a trait,
/// an impl of a type the index does not hold): the type its `impl` names, as rust-analyzer goes, or the trait or
/// type it is used in. The index records `Self` as the type itself, in whatever file: it goes first (review of
/// 2bca7861: `Self` stopped at the impl's header instead of `pub struct Grid`).
pub(crate) fn self_type(file: &str, text: &str, line: u32, character: u32) -> Option<serde_json::Value> {
    let tree = parse(text);
    let i = token_index(&tree, byte_offset(text, line, character)?)?;
    if tree.tokens[i].kind != T::SelfType {
        return None;
    }
    let node = tree.covering(tree.tokens[i].start as usize);
    let owner = std::iter::once(node).chain(tree.ancestors(node)).find(|&a| matches!(tree.kind(a), K::Impl | K::Trait | K::Struct | K::Enum | K::Union))?;
    let r = match tree.kind(owner) {
        K::Impl => impl_types(&tree, owner).last().filter(|&&t| tree.kind(t) == K::PathType).and_then(|&t| type_name(&tree, t)),
        _ => tree.child(owner, K::Name).map(|n| tree.range(n)),
    }?;
    let (s, e) = (position(text, r.start), position(text, r.end));
    Some(serde_json::json!({ "uri": crate::lsp::protocol::path_to_uri(file), "range": { "start": { "line": s.0, "character": s.1 }, "end": { "line": e.0, "character": e.1 } } }))
}

/// The location of the binding a pattern introduces at LSP position (`line`, `character`) of `file` (`text`).
pub(crate) fn binding(file: &str, text: &str, line: u32, character: u32) -> Option<serde_json::Value> {
    let tree = parse(text);
    let i = token_index(&tree, byte_offset(text, line, character)?)?;
    let tok = tree.tokens[i];
    let node = tree.covering(tok.start as usize);
    let is_binding = matches!(tok.kind, T::Ident | T::RawIdent) && tree.kind(node) == K::Name && tree.parent(node).is_some_and(|p| tree.kind(p) == K::IdentPat);
    is_binding.then(|| {
        let (s, e) = (position(text, tok.start as usize), position(text, tok.end as usize));
        serde_json::json!({ "uri": crate::lsp::protocol::path_to_uri(file), "range": { "start": { "line": s.0, "character": s.1 }, "end": { "line": e.0, "character": e.1 } } })
    })
}

/// The byte offset of LSP position (`line`, UTF-16 `character`), both 0-based, in `text`.
pub(crate) fn byte_offset(text: &str, line: u32, character: u32) -> Option<usize> {
    let start = if line == 0 { 0 } else { text.match_indices('\n').nth(line as usize - 1)?.0 + 1 };
    let mut units = 0;
    for (i, c) in text[start..].char_indices() {
        if units >= character as usize || c == '\n' {
            return Some(start + i);
        }
        units += c.len_utf16();
    }
    Some(text.len())
}

/// The LSP position (0-based line, UTF-16 character) of byte `offset` of `text`.
pub(crate) fn position(text: &str, offset: usize) -> (u32, u32) {
    let before = &text[..offset.min(text.len())];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    (before.matches('\n').count() as u32, before[line_start..].encode_utf16().count() as u32)
}

#[cfg(test)]
#[path = "syntactic_tests.rs"]
mod tests;
