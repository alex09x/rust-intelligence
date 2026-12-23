/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A function body inlined into another file of its crate: the names it uses (types, modules, functions) are written
//! as the paths the index resolved them to in the function's own file (`crate::wtr::stdout_buffered_line`), and every
//! item, field and method it reaches must be visible from there (`pub` or `pub(crate)`); a trait's method also needs
//! the trait in scope at the call site.

use super::action_default_safety::is_rust_kw_or_prelude;
use super::action_inline_callers_members::struct_field_vis;
use super::action_parse::{is_ident_byte, mask_comments_and_strings};
use super::action_parse_decl::next_ident_token;
use ridx_format::{raw_names, DefKind, ItemVis, WorkspaceIndex};
use ridx_syntax::sema_fn::norm_ident;
use std::collections::{HashMap, HashSet};

/// A name in `masked` at `[i, end)` that is written as a path when moved: a type (`Name`), a path head (`m::`), a
/// called function (`f(`), or a bare value (`poll_fn(trace_leaf)`, `x = limit;`: a function item, const or static;
/// locals are left out by the caller), not after `.`/`::` and not a macro.
fn is_candidate(masked: &str, i: usize, end: usize, tok: &str) -> bool {
    let before = masked[..i].trim_end();
    let after = masked[end..].trim_start();
    // The prefix of a masked literal (`b'\n'`, `br"…"`) is no name.
    let literal_prefix = matches!(tok, "b" | "br" | "r" | "c" | "cr") && !masked[end..].starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '(');
    !literal_prefix
        && !before.ends_with("::")
        && !before.ends_with('.')
        && !after.starts_with('!')
        && !(after.starts_with(':') && !after.starts_with("::"))
        && (after.starts_with("::")
            || after.starts_with('(')
            || norm_ident(tok).starts_with(|c: char| c.is_ascii_uppercase())
            || (before.ends_with(['(', ',', '=', '{', ';']) && after.starts_with([',', ')', ';', ']', '}'])))
}

/// Identifier tokens of `masked`, as `(start, end)`.
pub(crate) fn tokens(masked: &str) -> Vec<(usize, usize)> {
    let b = masked.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        if (b[i].is_ascii_alphabetic() || b[i] == b'_') && (i == 0 || !is_ident_byte(b[i - 1]) && b[i - 1] != b'\'') {
            if let Some((_, end)) = next_ident_token(masked, i) {
                out.push((i, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Whether the identifier `tok` is one of `locals`, which are named without `r#`.
fn is_local(locals: &HashSet<String>, tok: &str) -> bool {
    locals.contains(tok.strip_prefix("r#").unwrap_or(tok))
}

/// `(line, col)` (1-based) of byte `at` in `src`.
pub(crate) fn line_col(src: &str, at: usize) -> (u32, u32) {
    let line_start = src[..at].rfind('\n').map_or(0, |p| p + 1);
    (src[..line_start].matches('\n').count() as u32 + 1, src[line_start..at].chars().count() as u32 + 1)
}

/// Whether an item of `vis` defined in crate `def_crate` is reachable from another module of `dest_crate`.
pub(crate) fn reachable(vis: ItemVis, def_crate: &str, dest_crate: &str) -> bool {
    vis == ItemVis::Public || (vis == ItemVis::Crate && def_crate == dest_crate)
}

/// Narrows `within` (the crate-relative module a destination must lie in) to `module`: the deeper of two nested modules,
/// `None` when they are apart.
pub(crate) fn narrow(within: &mut Option<String>, module: String) -> Option<()> {
    let inside = |inner: &str, outer: &str| inner == outer || inner.starts_with(&format!("{outer}::"));
    match within.as_deref() {
        Some(w) if inside(w, &module) => {}
        Some(w) if !inside(&module, w) => return None,
        _ => *within = Some(module),
    }
    Some(())
}

/// The paths to write for the names of `body` (at byte `start` of `fn_src`, the text of `fn_file`) in another file of
/// `crate_name`, keyed by name, and the module a destination must lie in for private items on those paths to be
/// visible; `None` when a name resolves to something unreachable or to two items. Generic parameters get no path: a
/// body or parameter type that names one is refused when the paths are applied. With `external` the destination is
/// another crate that depends on `crate_name`, where its items are written `krate::…` and must be public.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cross_file_paths(
    body: &str,
    fn_src: &str,
    fn_file: &str,
    start: usize,
    ws: &WorkspaceIndex,
    crate_name: &str,
    locals: &HashSet<String>,
    external: bool,
) -> Option<CrossFilePaths> {
    let mut within: Option<String> = None;
    let mut ty_params: HashSet<String> = HashSet::new();
    let masked = mask_comments_and_strings(body);
    let pairs = ws.resolved_reader_file_ids(fn_file);
    let names: Vec<(usize, usize)> = tokens(&masked)
        .into_iter()
        .filter(|&(i, e)| {
            let tok = &masked[i..e];
            // A prelude name (`None`) is resolved too: a glob import (`use self::RenameRule::*`) may make it another item.
            let prelude_item = is_rust_kw_or_prelude(tok) && tok.starts_with(|c: char| c.is_ascii_uppercase()) && tok != "Self";
            is_candidate(&masked, i, e, tok) && (prelude_item || !is_rust_kw_or_prelude(tok)) && !is_local(locals, tok) && !matches!(tok, "self" | "Self" | "crate" | "this")
        })
        .collect();
    let positions: Vec<(u32, u32)> = names.iter().map(|&(i, _)| line_col(fn_src, start + i)).collect();
    let mut out: HashMap<String, String> = HashMap::new();
    for (&(i, e), def) in names.iter().zip(ws.resolve_definitions_in(&pairs, fn_file, &positions)) {
        let tok = &masked[i..e];
        // A prelude name that is the prelude's item (or that the index does not resolve) stays as it is.
        if is_rust_kw_or_prelude(tok) && def.as_ref().is_none_or(|d| matches!(d.path.split("::").next(), Some("core" | "alloc" | "std"))) {
            continue;
        }
        let def = def?;
        if def.kind == DefKind::TyParam {
            ty_params.insert(tok.to_string());
            continue;
        }
        let named = def.path.rsplit("::").next().is_some_and(|name| raw_names::is_token_of(tok, name));
        if !named || matches!(def.kind, DefKind::Local | DefKind::Field | DefKind::Use | DefKind::Macro) {
            return None;
        }
        let reader = def.reader_idx.and_then(|r| ws.readers().get(r))?;
        let def_crate = reader.crate_name().replace('-', "_");
        let root = def.path.split("::").next().unwrap_or("");
        let path = if matches!(root, "core" | "alloc" | "std") {
            // A standard item is written through `std` where it has a public path: its own when short, else the
            // re-export the index records one module down (`std::ffi::os_str::OsStr` -> `std::ffi::OsStr`).
            let segs: Vec<&str> = def.path.split("::").collect();
            if segs.len() <= 3 {
                format!("std::{}", segs[1..].join("::"))
            } else {
                super::action_default_qualify::path_for(ws, &def, crate_name, true).filter(|p| p.starts_with("std::") || p.starts_with("core::"))?
            }
        } else if def_crate == crate_name && external {
            // The function's own crate seen from a crate that depends on it: public modules or a root re-export, and
            // a struct built here public in every field.
            let builds = masked[e..].trim_start().starts_with(['(', '{']);
            if builds && def.kind == DefKind::Struct && !struct_field_vis(reader, def.path)?.iter().all(|v| *v == ItemVis::Public) {
                return None;
            }
            super::action_default_qualify::path_for(ws, &def, "", true).filter(|p| !p.starts_with("crate::"))?
        } else if def_crate == crate_name {
            // A private item of the crate root is visible in the whole crate; one deeper only in its own module and
            // the modules inside it, so every segment past the first is `pub` or `pub(crate)`, or private with the
            // destination inside its parent.
            let rel = ridx_format::item_path::to_root(def.path, &def_crate);
            let segs: Vec<&str> = rel.split("::").collect();
            let mut written = rel.to_string();
            for k in 1..segs.len() {
                let prefix = segs[..=k].join("::");
                let vis = reader.find_definition_by_path(&format!("{def_crate}::{prefix}")).or_else(|| reader.find_definition_by_path(&prefix)).map(|d| d.item_vis());
                match vis {
                    Some(v) if reachable(v, &def_crate, crate_name) => {}
                    // A private module whose parent re-exports the item (`pub(crate) use self::any_value::AnyValue;`):
                    // written through the re-export, which the crate sees.
                    Some(ItemVis::Private) if k + 1 < segs.len() && super::action_inline_callers_members::reexported_above(ws, &def, segs[k]) => {
                        written = format!("{}::{}", segs[..k].join("::"), segs[segs.len() - 1]);
                        break;
                    }
                    Some(ItemVis::Private) => narrow(&mut within, segs[..k].join("::"))?,
                    _ => return None,
                }
            }
            // A struct built here (`Name(..)`, `Name { .. }`) needs each field visible too: a private one only inside
            // the struct's module.
            let builds = masked[e..].trim_start().starts_with(['(', '{']);
            if builds && def.kind == DefKind::Struct {
                let parent = rel.rsplit_once("::").map(|(p, _)| p);
                for vis in struct_field_vis(reader, def.path)? {
                    match (vis, parent) {
                        (v, _) if reachable(v, &def_crate, crate_name) => {}
                        (ItemVis::Private, None) => {}
                        (ItemVis::Private, Some(p)) => narrow(&mut within, p.to_string())?,
                        _ => return None,
                    }
                }
            }
            format!("crate::{written}")
        } else if !def.path.contains("::") && def.path.replace('-', "_") == def_crate {
            // Another crate named by itself (`clap::Arg`): its name, the extern name the function's crate uses.
            def_crate.clone()
        } else {
            // Another crate's item, which the function's crate (the callers' too) depends on: through its public
            // modules or a root re-export.
            super::action_default_qualify::path_for(ws, &def, crate_name, true).filter(|p| !p.starts_with("crate::"))?
        };
        if out.insert(tok.to_string(), path.clone()).is_some_and(|p| p != path) {
            return None;
        }
    }
    super::action_inline_callers_members::assoc_calls_reachable(body, fn_src, fn_file, start, ws, crate_name, external, &mut within)?;
    Some(CrossFilePaths { paths: out, within, ty_params })
}

/// What [`cross_file_paths`] found: each name's path, the crate-relative module a destination must lie in, and the
/// generic parameters named.
pub(crate) struct CrossFilePaths {
    pub paths: HashMap<String, String>,
    pub within: Option<String>,
    pub ty_params: HashSet<String>,
}

/// A parameter's type `t` for a binding in another file: its names written as paths and each generic parameter as `_`
/// (`&F` → `&_`, which keeps the reference the argument coerces to); `None` when a name has no path or a generic
/// parameter is projected (`F::Output`).
pub(crate) fn binding_type(t: &str, p: &CrossFilePaths, locals: &HashSet<String>) -> Option<String> {
    let masked = mask_comments_and_strings(t);
    let mut out = t.to_string();
    for (i, e) in tokens(&masked).into_iter().rev() {
        if p.ty_params.contains(&masked[i..e]) {
            if masked[e..].trim_start().starts_with("::") {
                return None;
            }
            out.replace_range(i..e, "_");
        }
    }
    apply_paths(&out, &p.paths, locals)
}

/// `body` with each name of `paths` written as its path; `None` when a name to move is left without one.
pub(crate) fn apply_paths(body: &str, paths: &HashMap<String, String>, locals: &HashSet<String>) -> Option<String> {
    let masked = mask_comments_and_strings(body);
    let mut out = body.to_string();
    for (i, e) in tokens(&masked).into_iter().rev() {
        let tok = &masked[i..e];
        if !is_candidate(&masked, i, e, tok)
            || (is_rust_kw_or_prelude(tok) && !paths.contains_key(tok))
            || is_local(locals, tok)
            || matches!(tok, "self" | "Self" | "crate" | "this" | "ret")
        {
            continue;
        }
        out.replace_range(i..e, paths.get(tok)?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{apply_paths, binding_type, is_candidate, narrow, CrossFilePaths};
    use std::collections::{HashMap, HashSet};

    #[test]
    fn writes_moved_names_as_paths() {
        let body = "let s = Style::new(); helper(s.len(), io::stdout()); vec.push(x); Ok::<u8, Error>(1)";
        let at = |w: &str| body.find(w).unwrap();
        assert!(is_candidate(body, at("Style"), at("Style") + 5, "Style"));
        assert!(is_candidate(body, at("helper"), at("helper") + 6, "helper"));
        assert!(!is_candidate(body, at("push"), at("push") + 4, "push"), "a method");
        assert!(is_candidate("x: r#Style", 3, 10, "r#Style") && !is_candidate("x: r#style", 3, 10, "r#style"));
        let paths: HashMap<String, String> = [("Style", "crate::fmt::Style"), ("helper", "crate::util::helper"), ("io", "std::io"), ("Error", "crate::Error")]
            .into_iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        let locals: HashSet<String> = ["s", "vec", "x"].into_iter().map(String::from).collect();
        let out = apply_paths(body, &paths, &locals).unwrap();
        assert_eq!(out, "let s = crate::fmt::Style::new(); crate::util::helper(s.len(), std::io::stdout()); vec.push(x); Ok::<u8, crate::Error>(1)");
        assert!(apply_paths("Unknown::new()", &paths, &locals).is_none(), "a name without a path");
    }

    #[test]
    fn generic_parameters_bind_as_placeholders_and_private_items_narrow_the_destination() {
        let p = CrossFilePaths { paths: [("Style".to_string(), "crate::fmt::Style".to_string())].into(), within: None, ty_params: ["F".to_string(), "T".to_string()].into() };
        let none = HashSet::new();
        assert_eq!(binding_type("&mut F", &p, &none).as_deref(), Some("&mut _"));
        assert_eq!(binding_type("Vec<(T, Style)>", &p, &none).as_deref(), Some("Vec<(_, crate::fmt::Style)>"));
        assert!(binding_type("F::Output", &p, &none).is_none(), "a projection has no placeholder");
        let mut within = None;
        assert!(narrow(&mut within, "sync".into()).is_some() && narrow(&mut within, "sync::notify".into()).is_some());
        assert_eq!(within.as_deref(), Some("sync::notify"));
        assert!(narrow(&mut within, "sync".into()).is_some(), "an outer module is implied");
        assert!(narrow(&mut within, "runtime".into()).is_none(), "no module lies in both");
    }
}
