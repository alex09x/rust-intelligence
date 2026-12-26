/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `cfg` gates at the cursor: whether the code there is compiled, and by which unit.

use std::ops::Range;
use std::path::Path;

use ridx_syntax::name_res::{eval_attr_bracket_tokens, eval_inner_attrs, eval_outer_attrs, parts_with_attributes, CrateId, EffectiveAttrs, ItemDb};
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, Token, TokenKind as T};

use super::v5_db::RidxV5ItemDb;

/// Whether the attributes in a node of `kind` are about the parts that they stand in front of, and not about all of it.
fn has_parts(kind: K) -> bool {
    matches!(kind, K::SourceFile | K::ItemList | K::BlockExpr | K::ArgList | K::ParenExpr | K::TupleExpr | K::ArrayExpr)
}

/// What `call` has between its brackets, if it is the call of a macro and there can be a condition, and the byte that this starts at. It is not
/// parsed with the rest, and most macros that are called with items and statements hand them on with their attributes.
pub(crate) fn inside_call<'t>(st: &SyntaxTree<'t>, call: NodeId) -> Option<(usize, &'t str)> {
    let brackets = st.range(st.child(call, K::TokenTree).filter(|_| st.kind(call) == K::MacroCall)?);
    let inside = st.src.get(brackets.start + 1..brackets.end.saturating_sub(1))?;
    inside.contains("cfg").then_some((brackets.start + 1, inside))
}

/// Whether `attribute`, all tokens of one, leaves nothing out.
fn is_enabled(st: &SyntaxTree<'_>, attribute: &[Token], db: &dyn ItemDb, krate: CrateId) -> bool {
    let Some(open) = attribute.iter().position(|t| t.kind == T::LBracket) else { return true };
    let close = attribute.iter().rposition(|t| t.kind == T::RBracket).filter(|&c| c > open).unwrap_or(attribute.len());
    let mut eff = EffectiveAttrs::default();
    eval_attr_bracket_tokens(st.src, &attribute[open + 1..close], db, krate, &mut eff);
    eff.enabled
}

fn check_node_cfg_at(st: &SyntaxTree<'_>, nid: NodeId, b: usize, db: &dyn ItemDb, krate: CrateId) -> bool {
    let r = st.range(nid);
    if b < r.start || b > r.end {
        return true;
    }
    if matches!(st.kind(nid), K::SourceFile | K::ItemList | K::BlockExpr) {
        let mut inner_eff = EffectiveAttrs::default();
        eval_inner_attrs(st, nid, db, krate, &mut inner_eff);
        if !inner_eff.enabled {
            return false;
        }
    }
    if !has_parts(st.kind(nid)) && st.children(nid).next().is_some_and(|c| st.kind(c) == K::Attr) && !eval_outer_attrs(st, nid, db, krate).enabled {
        return false;
    }
    // The fields and variants of a type are no nodes.
    let is_there = |part: &Range<usize>| part.start <= b && b <= part.end;
    let parts = parts_with_attributes(st, nid).into_iter().filter(|part| is_there(&part.range()));
    if !parts.flat_map(|part| part.attributes).all(|attribute| is_enabled(st, attribute, db, krate)) {
        return false;
    }
    if let Some((start, inside)) = inside_call(st, nid).filter(|(start, inside)| *start <= b && b <= start + inside.len()) {
        let inside = ridx_syntax::parse(inside);
        if !check_node_cfg_at(&inside, inside.root(), b - start, db, krate) {
            return false;
        }
    }
    let mut pattrs = [NodeId(0); 8];
    let mut plen = 0usize;
    for ch in st.children(nid) {
        if st.kind(ch) == K::Attr {
            let toks = st.tokens_of(ch);
            let mut sig = toks.iter().filter(|t| !t.is_trivia());
            let is_inner = matches!(sig.next().map(|t| t.kind), Some(T::Hash)) && matches!(sig.next().map(|t| t.kind), Some(T::Bang));
            if !is_inner && plen < pattrs.len() {
                pattrs[plen] = ch;
                plen += 1;
            }
            continue;
        }
        let cr = st.range(ch);
        if cr.start > b {
            break;
        }
        if b <= cr.end {
            if !pattrs[..plen].iter().all(|&pa| is_enabled(st, st.tokens_of(pa), db, krate)) {
                return false;
            }
            if !check_node_cfg_at(st, ch, b, db, krate) {
                return false;
            }
        }
        plen = 0;
    }
    true
}

/// Whether a file with the text `st` leaves itself out of `krate`: `#![cfg(windows)]`.
pub(super) fn leaves_itself_out(st: &SyntaxTree<'_>, db: &RidxV5ItemDb<'_>, krate: CrateId) -> bool {
    let mut own = EffectiveAttrs::default();
    eval_inner_attrs(st, st.root(), db, krate, &mut own);
    !own.enabled
}

/// The parts of `st` that have a `#[cfg(…)]`, items, fields, statements and arms of a `match`, in the calls of macros too: the bytes of each, and
/// one of those that its conditions are about. The attributes of an item are in it, and in a block they stand in front. One with `!` is about what it is in.
fn parts_with_cfg(st: &SyntaxTree<'_>) -> Vec<(Range<usize>, usize)> {
    let mut parts = Vec::new();
    for attribute in st.descendants(st.root()).filter(|&node| st.kind(node) == K::Attr && st.text(node).contains("cfg")) {
        let Some(around) = st.parent(attribute) else { continue };
        if st.tokens_of(attribute).iter().filter(|token| !token.is_trivia()).nth(1).is_some_and(|token| token.kind == T::Bang) {
            let whole = if around == st.root() { 0..st.src.len() } else { st.range(st.parent(around).unwrap_or(around)) };
            parts.push((whole, st.range(attribute).start));
            continue;
        }
        let part = if has_parts(st.kind(around)) { st.children(around).skip_while(|&part| part != attribute).find(|&part| st.kind(part) != K::Attr) } else { Some(around) };
        let Some(part) = part else { continue };
        let from = st.children(part).take_while(|&own| st.kind(own) == K::Attr).last().map_or(0, |last| st.range(last).end);
        let start = st.tokens_of(part).iter().find(|token| !token.is_trivia() && token.start as usize >= from);
        parts.extend(start.map(|start| (st.range(part), start.start as usize)));
    }
    let types = st.descendants(st.root()).filter(|&node| st.text(node).contains("cfg"));
    let of_types = types.flat_map(|item| parts_with_attributes(st, item)).filter(|part| part.has_cfg(st.src));
    parts.extend(of_types.map(|part| (part.range(), part.start())));
    for (start, inside) in st.descendants(st.root()).filter_map(|node| inside_call(st, node)) {
        parts.extend(parts_with_cfg(&ridx_syntax::parse(inside)).into_iter().map(|(part, at)| (start + part.start..start + part.end, start + at)));
    }
    parts
}

/// The code of `st`, the file `canon`, that is compiled by no unit that has the file: the bytes of each item or statement.
pub(super) fn left_out_parts(st: &SyntaxTree<'_>, db: &RidxV5ItemDb<'_>, unit: usize, canon: &Path) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = Vec::new();
    for (part, at) in parts_with_cfg(st) {
        let is_known = found.iter().any(|known| known.start <= part.start && part.end <= known.end);
        if !is_known && is_inside_inactive_target_cfg(st, at as u32, db, unit, canon) {
            // An attribute with `!` comes behind those of the parts in front of it.
            found.retain(|known| known.end <= part.start || part.end <= known.start);
            found.push(part);
        }
    }
    found
}

#[inline]
pub(super) fn is_enabled_in(st: &SyntaxTree<'_>, off: u32, db: &dyn ItemDb, krate: CrateId) -> bool {
    check_node_cfg_at(st, st.root(), off as usize, db, krate)
}

/// Whether the code at `off` is compiled by no unit that compiles `canon` (the cursor sits in inactive `cfg` code).
pub(crate) fn is_inside_inactive_target_cfg(st: &SyntaxTree<'_>, off: u32, db: &RidxV5ItemDb<'_>, primary_r_idx: usize, canon: &Path) -> bool {
    unit_enabling_cursor(st, off, db, primary_r_idx, canon).is_none()
}

/// The unit whose `cfg` compiles the code at `off`: `primary_r_idx` when it does, otherwise another workspace unit
/// that compiles the same file (a test harness for `#[cfg(test)]` code), or `None` when no unit does.
pub(crate) fn unit_enabling_cursor(st: &SyntaxTree<'_>, off: u32, db: &RidxV5ItemDb<'_>, primary_r_idx: usize, canon: &Path) -> Option<usize> {
    if !st.src.contains("cfg") || is_enabled_in(st, off, db, CrateId(primary_r_idx as u32)) {
        return Some(primary_r_idx);
    }
    if let Some(units) = db.units_of(&db.src, canon) {
        for &(u, _) in units {
            let meta = &db.metas[u];
            if u != primary_r_idx && !meta.is_dependency && meta.target_kind != "custom-build" && is_enabled_in(st, off, db, CrateId(u as u32)) {
                return Some(u);
            }
        }
        return None;
    }
    let primary_meta = &db.metas[primary_r_idx];
    for u in 0..db.ws.crate_count() {
        if u == primary_r_idx {
            continue;
        }
        let meta = &db.metas[u];
        if meta.is_dependency || meta.target_kind == "custom-build" {
            continue;
        }
        let shares_target = super::query_unit::reader_stores(db.ws, u, canon)
            || (meta.source_root.is_some() && meta.source_root == primary_meta.source_root && meta.crate_name == primary_meta.crate_name);
        if shares_target && is_enabled_in(st, off, db, CrateId(u as u32)) {
            return Some(u);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use ridx_syntax::name_res::MemItemDb;

    #[test]
    fn a_condition_is_about_the_part_behind_it() {
        let mut db = MemItemDb::new();
        db.add_cfg_flag(CrateId(0), "here");
        // A name with an `x` is in code that is left out.
        let text = "#[cfg(away)]\nuse x1;\nuse a1;\nfn a2(#[cfg(away)] x2: X3, a3: A4) {\n    #[cfg(away)]\n    use x4;\n    a5();\n    #[cfg(away)]\n    let x5 = x6();\n    #[cfg(away)]\n    x7(a);\n    \
                    a6(#[cfg(away)] x8, a7);\n    [#[cfg(away)] x9, a8];\n    (#[cfg(away)] x10, a9);\n    A10 { #[cfg(away)] x11: x12, a11: a12 };\n    match a13 {\n        #[cfg(away)]\n        X13 => x14,\n        \
                    A14 => a15,\n        #[cfg(away)]\n        X15 => x16,\n        #[cfg(here)]\n        A16 => a17,\n    }\n    #[cfg(away)]\n    x17()\n}\nmod a18 {\n    #![cfg(away)]\n    fn x18() {}\n}\nstruct A19 {\n    #[cfg(away)]\n    x20: X21,\n    a22: A23,\n}\n\
                    enum A24 {\n    A25 { a26: A27, #[cfg(away)] x28: X29 },\n    #[cfg(away)]\n    X30(X31),\n    A32,\n}\ncfg_a33! {\n    #[cfg(away)]\n    use x34;\n    mod a35;\n    cfg_a36! { #[cfg(away)] mod x37; mod a38; }\n}\n";
        let tree = ridx_syntax::parse(text);
        assert_eq!(tree.errors().count(), 0);
        let names = tree.tokens.iter().filter(|token| token.kind == T::Ident && token.text(text).ends_with(|c: char| c.is_ascii_digit()));
        let wrong: Vec<&str> =
            names.filter(|name| is_enabled_in(&tree, name.start, &db, CrateId(0)) == name.text(text).to_lowercase().starts_with('x')).map(|name| name.text(text)).collect();
        assert!(wrong.is_empty(), "{wrong:?}");
        let parts = parts_with_cfg(&tree);
        let starts: Vec<&str> = parts.iter().map(|(_, at)| text[*at..].split(|c: char| !c.is_alphanumeric()).next().unwrap()).collect();
        assert_eq!(starts, ["use", "x2", "use", "let", "x7", "x8", "x9", "x10", "x11", "X13", "X15", "A16", "x17", "", "x20", "x28", "X30", "use", "mod"]);
    }
}
