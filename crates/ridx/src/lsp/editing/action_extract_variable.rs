/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `Extract variable`: the selected expression gets a name, by a `let` in front of the statement that it is in. Offered for exactly one
//! expression, where the result compiles and computes the value as often as before: see [`super::extract_place`] for where the `let`
//! goes and [`super::extract_binding`] for how it holds the value.

use super::action_parse::{byte_to_utf16_pos, line_starts_of, utf16_pos_to_byte};
use super::action_suggest_name::{name_of_type, normalize, NameGenerator};
use super::assist_locals::{StdOnly, PRIMITIVES};
use super::extract_binding::Binding;
use super::extract_place::{LetPlace, Opened, Site, Types};
use crate::lsp::navigation::live_db_for;
use crate::lsp::protocol::uri_to_path;
use crate::overlay::OverlayManager;
use ridx_format::{raw_names, WorkspaceIndex};
use ridx_syntax::{sema_fn::norm_ident, NodeId, SyntaxKind as K, SyntaxTree, TokenKind as T};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::ops::Range;

/// The edits that give the expression at the bytes `sel` of `doc` a name.
pub(crate) fn extract_edits(doc: &str, sel: Range<usize>, types: &Types<'_>, std_only: StdOnly<'_>) -> Option<Vec<(Range<usize>, String)>> {
    let selected = doc.get(sel.clone())?;
    let sel = sel.start + (selected.len() - selected.trim_start().len())..sel.end - (selected.len() - selected.trim_end().len());
    if sel.is_empty() {
        return None;
    }
    let opened = Opened::around(doc, &sel, std_only)?;
    let tree = ridx_syntax::parse(&opened.text);
    let site = Site { tree: &tree, macros: &opened.macros, types };
    let inner = tree.covering(sel.start);
    let expr = std::iter::once(inner).chain(tree.ancestors(inner)).filter(|&n| tree.range(n) == sel).filter(|&n| tree.kind(n).is_expr() || tree.kind(n) == K::MacroCall).last()?;
    if !is_value(&site, expr) {
        return None;
    }
    let place = site.place(expr)?;
    let binding = site.binding(expr, place)?;
    let name = name_for(&site, expr);
    let (keyword, taken) = match binding {
        Binding::Plain => ("let", ""),
        Binding::Mut => ("let mut", ""),
        Binding::Ref => ("let", "&"),
        Binding::RefMut => ("let", "&mut "),
        Binding::Reborrow => ("let", "&*"),
        Binding::ReborrowMut => ("let", "&mut *"),
    };
    // `(a + b)` is `a + b` behind a `=`.
    let bare = std::iter::successors(Some(expr), |&n| (tree.kind(n) == K::ParenExpr).then(|| tree.children(n).next()).flatten()).last().unwrap_or(expr);
    let new_let = |indent: &str| format!("{keyword} {name} = {taken}{};", moved(&tree, doc, tree.range(bare), indent));
    let mut edits = Vec::new();
    match place {
        LetPlace::Instead(_) => return Some(vec![(sel.start..sel.start, format!("{keyword} {name} = "))]),
        LetPlace::Before(statement) => {
            let at = site.start(statement);
            let (line, indent) = line_of(doc, at);
            // On a line of its own, when the statement starts one.
            let is_first = doc[line..at].trim().is_empty();
            edits.push(if is_first { (line..line, format!("{indent}{}\n", new_let(indent))) } else { (at..at, format!("{} ", new_let(indent))) });
        }
        LetPlace::Around(body) => {
            let body = site.start(body)..tree.range(body).end;
            let (_, indent) = line_of(doc, body.start);
            let step = if indent.contains('\t') { "\t" } else { "    " };
            let inner = format!("{indent}{step}");
            edits.push((body.start..body.start, format!("{{\n{inner}{}\n{inner}", new_let(&inner))));
            let lines = line_starts(&tree, doc, body.clone()).into_iter().filter(|line| !sel.contains(line));
            edits.extend(lines.map(|line| (line..line, step.to_string())));
            edits.push((body.end..body.end, format!("\n{indent}}}")));
        }
    }
    edits.push(use_of_name(&tree, doc, expr, &name));
    // The brace that closes a body comes behind the name when that ends it.
    edits.sort_by_key(|(range, _)| (range.start, range.end));
    edits.dedup_by(|next, edit| {
        let is_adjoining = edit.0.end == next.0.start;
        if is_adjoining {
            edit.0.end = next.0.end;
            edit.1.push_str(&next.1);
        }
        is_adjoining
    });
    Some(edits)
}

/// Whether `expr` has a value that a variable can hold and that is more than a name.
fn is_value(site: &Site<'_>, expr: NodeId) -> bool {
    let tree = site.tree;
    match tree.kind(expr) {
        K::PathExpr | K::ReturnExpr | K::BreakExpr | K::ContinueExpr | K::LetExpr | K::UnderscoreExpr | K::ForExpr | K::WhileExpr | K::BecomeExpr => false,
        K::BlockExpr => tree.own_tokens(expr).any(|(_, t)| matches!(t.kind, T::Unsafe | T::Async)),
        K::IfExpr => tree.children(expr).filter(|&c| tree.kind(c).is_expr()).count() > 2,
        // What it takes and gives is known where it is an argument.
        K::ClosureExpr => tree.child(expr, K::ParamList).is_none_or(|params| tree.children(params).next().is_none()),
        K::BinExpr => !site.is_assignment(expr),
        K::ParenExpr => tree.children(expr).any(|inner| is_value(site, inner)),
        K::MacroCall => {
            let name = tree.child(expr, K::Path).map_or("", |path| tree.text(path));
            let is_known = matches!(name, "vec" | "format" | "matches" | "dbg" | "concat" | "stringify");
            is_known || (site.types.of)(tree.range(expr)).is_some_and(|ty| !ty.display.contains(['&', '\'']))
        }
        _ => true,
    }
}

/// The bytes that give way to the name of the variable, and what is written there: `Pack { size: … }` becomes `Pack { size }`.
fn use_of_name(tree: &SyntaxTree<'_>, doc: &str, expr: NodeId, name: &str) -> (Range<usize>, String) {
    let own = tree.range(expr);
    let field = tree.parent(expr).filter(|&p| tree.kind(p) == K::RecordExprField);
    if let Some(start) = field.and_then(|field| tree.own_tokens(field).find(|(_, t)| t.text(doc) == name)) {
        return (start.1.start as usize..own.end, name.to_string());
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let (before, after) = (doc[..own.start].ends_with(is_word), doc[own.end..].starts_with(is_word));
    let name = format!("{}{name}{}", if before { " " } else { "" }, if after { " " } else { "" });
    (own, name)
}

/// The start of the line of the byte `at`, and the white space there.
fn line_of(doc: &str, at: usize) -> (usize, &str) {
    let start = doc[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = &doc[start..];
    (start, &line[..line.len() - line.trim_start_matches([' ', '\t']).len()])
}

/// The starts of the lines in the bytes `range` behind its first one, without those inside a string or a comment.
fn line_starts(tree: &SyntaxTree<'_>, doc: &str, range: Range<usize>) -> Vec<usize> {
    let starts = doc[range.clone()].match_indices('\n').map(|(i, _)| range.start + i + 1);
    starts.filter(|&at| !tree.tokens.iter().any(|t| (t.start as usize) < at && at < t.end as usize && t.kind != T::Whitespace) && !doc[at..].starts_with(['\n', '\r'])).collect()
}

/// The text at the bytes `range`, its lines behind the first with the indentation `indent` for that of the line it starts on.
fn moved(tree: &SyntaxTree<'_>, doc: &str, range: Range<usize>, indent: &str) -> String {
    let ((_, own), mut text, mut from) = (line_of(doc, range.start), String::new(), range.start);
    for start in line_starts(tree, doc, range.clone()) {
        if doc[start..].starts_with(own) {
            text.push_str(&doc[from..start]);
            text.push_str(indent);
            from = start + own.len();
        }
    }
    text + &doc[from..range.end]
}

/// A name for the value of `expr` that no other name in the function is.
fn name_for(site: &Site<'_>, expr: NodeId) -> String {
    let tree = site.tree;
    let field = tree.parent(expr).filter(|&p| tree.kind(p) == K::RecordExprField);
    let field = field.and_then(|field| tree.own_tokens(field).find(|(_, t)| matches!(t.kind, T::Ident | T::RawIdent))).map(|(_, t)| t.text(tree.src));
    let of_type = || {
        let ty = (site.types.of)(tree.range(expr))?.display;
        name_of_type(&ty, &HashSet::new()).or_else(|| raw_names::is_keyword_in(&ty, 2024).then(|| format!("r#{ty}")))
    };
    let name = field.and_then(as_written).or_else(|| name_of_value(site, expr)).or_else(of_type).unwrap_or_else(|| "extracted".to_string());
    let function = tree.ancestors(expr).filter(|&a| tree.kind(a) == K::Fn).last().unwrap_or(tree.root());
    let mut names = NameGenerator::default();
    let taken = names_in(tree, function);
    let free = std::iter::repeat_with(|| names.suggest_name(norm_ident(&name))).find(|name| !taken.contains(&name.as_str()));
    // `r#type` is written so, and `type1` as it is.
    free.filter(|free| free != norm_ident(&name)).unwrap_or(name)
}

/// The name `written` in the text for a variable. What is a name there is one here, a keyword too.
fn as_written(written: &str) -> Option<String> {
    let name = norm_ident(written);
    normalize(name).filter(|_| name == written).or_else(|| (name != written || raw_names::is_keyword_in(name, 2024)).then(|| written.to_string()))
}

/// The names in `node` other than those of a member or of a field that is given a value.
fn names_in<'t>(tree: &'t SyntaxTree<'t>, node: NodeId) -> Vec<&'t str> {
    let fields = tree.descendants(node).filter(|&n| matches!(tree.kind(n), K::RecordExprField | K::RecordPatField));
    let fields: Vec<u32> = fields.filter_map(|n| tree.own_tokens(n).next()).map(|(_, t)| t.start).collect();
    let tokens: Vec<_> = tree.tokens_of(node).iter().filter(|t| !t.is_trivia()).collect();
    let is_member = |i: usize| i > 0 && tokens[i - 1].kind == T::Dot;
    let names = tokens.iter().enumerate().filter(|&(i, t)| matches!(t.kind, T::Ident | T::RawIdent) && !is_member(i) && !fields.contains(&t.start));
    names.map(|(_, t)| norm_ident(t.text(tree.src))).collect()
}

/// What the value is called where it comes from: the method, the function, the field or its type.
fn name_of_value(site: &Site<'_>, expr: NodeId) -> Option<String> {
    /// These say nothing about the value they give.
    const PASSING: &[&str] = &[
        "to_string",
        "as_str",
        "to_owned",
        "as_ref",
        "as_mut",
        "clone",
        "cloned",
        "copied",
        "expect",
        "unwrap",
        "unwrap_or",
        "unwrap_or_default",
        "unwrap_or_else",
        "iter",
        "iter_mut",
        "into_iter",
        "into",
        "borrow",
        "borrow_mut",
        "as_slice",
        "to_vec",
        "ok",
        "err",
        "map_err",
        "ok_or",
        "ok_or_else",
        "collect",
        "as_deref",
        "by_ref",
    ];
    let tree = site.tree;
    let first = || tree.children(expr).find(|&c| tree.kind(c).is_expr());
    match tree.kind(expr) {
        K::MethodCallExpr => {
            let method = tree.text(tree.child(expr, K::Name)?);
            if PASSING.contains(&method) {
                return name_of_value(site, first()?);
            }
            let given = ["get_", "to_", "as_"].iter().find_map(|prefix| method.strip_prefix(prefix));
            given.filter(|name| !PRIMITIVES.contains(name)).and_then(normalize).or_else(|| as_written(method))
        }
        K::FieldExpr => as_written(tree.text(tree.child(expr, K::Name)?)),
        K::CallExpr | K::RecordExpr | K::MacroCall => {
            let path = tree.child(expr, K::Path).or_else(|| tree.child(first()?, K::Path))?;
            let last = tree.children(path).last()?;
            let (_, name) = tree.own_tokens(last).find(|(_, t)| matches!(t.kind, T::Ident | T::RawIdent))?;
            as_written(name.text(tree.src)).filter(|_| tree.kind(expr) == K::CallExpr && !site.is_constructor(expr))
        }
        K::RefExpr | K::ParenExpr | K::TryExpr | K::AwaitExpr | K::CastExpr | K::PrefixExpr if site.operator(expr) != "-" => name_of_value(site, first()?),
        K::ClosureExpr => Some("f".to_string()),
        _ => None,
    }
}

/// The action for the `range` of `doc`, the text of the file `uri` as it is now. Without an index what needs types is not offered.
pub(super) fn extract_variable_action(
    doc: &str,
    uri: &str,
    range: &Value,
    doc_version: Option<i32>,
    workspace: Option<&WorkspaceIndex>,
    overlays: &OverlayManager,
) -> Option<Value> {
    let file = uri_to_path(uri);
    let live = workspace.map(|ws| (ws, live_db_for(ws)));
    let types = Types {
        of: &|expr| live.as_ref().and_then(|(ws, live)| live.lock().unwrap_or_else(|e| e.into_inner()).expr_type(ws, &file, expr, Some(overlays))),
        parameters: &|callee| live.as_ref().and_then(|(ws, live)| live.lock().unwrap_or_else(|e| e.into_inner()).parameters(ws, &file, callee, Some(overlays))),
        method: &|name| live.as_ref().and_then(|(ws, live)| live.lock().unwrap_or_else(|e| e.into_inner()).method(ws, &file, name, Some(overlays))),
    };
    let std_only = |name: &str| workspace.is_some_and(|ws| super::assist_locals::std_only(ws, overlays, &file)(name));
    let starts = line_starts_of(doc);
    let byte = |at: &Value| utf16_pos_to_byte(doc, &starts, at["line"].as_u64()? as u32, at["character"].as_u64()? as u32);
    let place = |at: usize| {
        let (line, character) = byte_to_utf16_pos(doc, &starts, at);
        json!({ "line": line, "character": character })
    };
    let edits = extract_edits(doc, byte(&range["start"])?..byte(&range["end"])?, &types, &std_only)?;
    let edits: Vec<Value> = edits.into_iter().map(|(range, text)| json!({ "range": { "start": place(range.start), "end": place(range.end) }, "newText": text })).collect();
    let mut edit = json!({ "changes": { uri: edits } });
    if let Some(version) = doc_version {
        edit["documentChanges"] = json!([{ "textDocument": { "uri": uri, "version": version }, "edits": edits }]);
    }
    let data = json!({ "uri": uri, "version": doc_version, "kind": "refactor.extract", "range": range });
    Some(json!({ "title": "Extract variable", "kind": "refactor.extract", "data": data, "edit": edit }))
}
