/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Crate-level lint, coherence, and scope-isolation checks for compile-safe code actions.

use super::action_parse::{is_ident_byte, mask_comments_and_strings};
use super::action_parse_decl::{find_header_terminator, next_ident_token};
use super::action_parse_items::{contains_word, has_keyword, skip_balanced};
use std::path::{Path, PathBuf};

pub(crate) fn crate_denies_missing_docs(masked_doc: &str, file_path: &str) -> bool {
    if masked_denies_missing_docs(masked_doc) {
        return true;
    }
    if file_path.is_empty() {
        return false;
    }
    if let Some(crate_dir) = find_enclosing_crate_dir(Path::new(file_path)) {
        for entry in ["src/lib.rs", "src/main.rs"] {
            if let Ok(raw) = std::fs::read_to_string(crate_dir.join(entry)) {
                if raw.contains("missing_docs") && masked_denies_missing_docs(&mask_comments_and_strings(&raw)) {
                    return true;
                }
            }
        }
        if let Ok(toml_raw) = std::fs::read_to_string(crate_dir.join("Cargo.toml")) {
            if toml_raw.lines().any(|l| l.contains("missing_docs") && (l.contains("deny") || l.contains("forbid"))) {
                return true;
            }
        }
    }
    false
}

/// Whether an unused new item breaks the build: the file, the package's crate roots or its `[lints]` deny (or forbid)
/// `warnings`, `dead_code` or `unused`.
pub(crate) fn crate_denies_dead_code(masked_doc: &str, file_path: &str) -> bool {
    // The level the inner attributes leave, in order: a later `allow(dead_code)` lifts a `deny(warnings)`; a
    // `forbid` stays.
    // `Some(denied)` when the text's inner attributes set a level, `None` when they leave the outer one.
    let level = |masked: &str| {
        let mb = masked.as_bytes();
        let (mut state, mut forbidden) = (None, false);
        let mut i = 0usize;
        while let Some(at) = masked[i..].find("#!").map(|p| i + p) {
            let k = at + 2 + (masked[at + 2..].len() - masked[at + 2..].trim_start().len());
            let Some(end_a) = skip_balanced(mb, k, b'[', b']') else { break };
            match dead_code_level(masked[k + 1..end_a - 1].trim()) {
                Some("forbid") => forbidden = true,
                Some("deny") => state = Some(true),
                Some(_) => state = Some(false),
                None => {}
            }
            i = end_a;
        }
        if forbidden {
            Some(true)
        } else {
            state
        }
    };
    if let Some(denied) = level(masked_doc) {
        return denied;
    }
    let denies = |masked: &str| level(masked) == Some(true);
    let Some(crate_dir) = (!file_path.is_empty()).then(|| find_enclosing_crate_dir(Path::new(file_path))).flatten() else { return false };
    for entry in ["src/lib.rs", "src/main.rs"] {
        if let Ok(raw) = std::fs::read_to_string(crate_dir.join(entry)) {
            if denies(&mask_comments_and_strings(&raw)) {
                return true;
            }
        }
    }
    std::fs::read_to_string(crate_dir.join("Cargo.toml")).is_ok_and(|toml| {
        toml.lines().any(|l| {
            let l = l.trim();
            ["warnings", "dead_code", "unused"].iter().any(|n| l.starts_with(n) && l[n.len()..].trim_start().starts_with('=')) && (l.contains("deny") || l.contains("forbid"))
        })
    })
}

/// The level (`deny`, `forbid`, `allow`, `warn`) an inner attribute's body sets for dead code: `deny`/`forbid` of
/// `warnings`, `dead_code` or `unused`, `allow`/`warn` of `dead_code` or `unused` (also as a `cfg_attr` tail). Other
/// attributes that mention them (`doc(test(attr(deny(warnings))))` for doctests) set nothing.
fn dead_code_level(body: &str) -> Option<&'static str> {
    let (name, args) = match body.find('(') {
        Some(p) if body.ends_with(')') => (body[..p].trim(), &body[p + 1..body.len() - 1]),
        _ => return None,
    };
    let parts = super::action_generics_sub::split_top_level_commas(args);
    let names = |set: &[&str]| parts.iter().any(|l| set.contains(&l.trim()));
    match name {
        "deny" if names(&["warnings", "dead_code", "unused"]) => Some("deny"),
        "forbid" if names(&["warnings", "dead_code", "unused"]) => Some("forbid"),
        "allow" if names(&["dead_code", "unused"]) => Some("allow"),
        "warn" if names(&["dead_code", "unused"]) => Some("warn"),
        "cfg_attr" => parts.iter().skip(1).filter_map(|p| dead_code_level(p.trim())).next_back(),
        _ => None,
    }
}

fn masked_denies_missing_docs(masked: &str) -> bool {
    let mb = masked.as_bytes();
    let (mut warns_md, mut denies_warn) = (false, false);
    let mut i = 0usize;
    while i + 2 < mb.len() {
        if &mb[i..i + 2] == b"#!" {
            let mut k = i + 2;
            while k < mb.len() && mb[k].is_ascii_whitespace() {
                k += 1;
            }
            if let Some(end_a) = skip_balanced(mb, k, b'[', b']') {
                let inner = &masked[k + 1..end_a - 1];
                if (contains_word(inner, "deny") || contains_word(inner, "forbid")) && contains_word(inner, "missing_docs") {
                    return true;
                }
                if contains_word(inner, "warn") && contains_word(inner, "missing_docs") {
                    warns_md = true;
                }
                if (contains_word(inner, "deny") || contains_word(inner, "forbid")) && contains_word(inner, "warnings") {
                    denies_warn = true;
                }
                i = end_a;
                continue;
            }
        }
        i += 1;
    }
    warns_md && denies_warn
}

pub(crate) fn crate_already_implements_conversion_for(masked_doc: &str, file_path: &str, type_name: &str, field_ty: &str) -> bool {
    if doc_has_conversion_for(masked_doc, type_name, field_ty) {
        return true;
    }
    if file_path.is_empty() {
        return false;
    }
    let Some(crate_dir) = find_enclosing_crate_dir(Path::new(file_path)) else {
        return false;
    };
    let mut stack = vec![crate_dir.join("src")];
    let mut visited = 0usize;
    let cur_path = Path::new(file_path);
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|e| e.to_str()) == Some("rs") && p != cur_path {
                visited += 1;
                if visited > 128 {
                    return false;
                }
                let Ok(raw) = std::fs::read_to_string(&p) else { continue };
                if !raw.contains(type_name) || !(raw.contains("From") || raw.contains("from")) {
                    continue;
                }
                let m = mask_comments_and_strings(&raw);
                if contains_word(&m, type_name) && doc_has_conversion_for(&m, type_name, field_ty) {
                    return true;
                }
            }
        }
    }
    false
}

fn find_enclosing_crate_dir(start: &Path) -> Option<PathBuf> {
    let mut cur = start.parent()?;
    for _ in 0..6 {
        if cur.join("Cargo.toml").is_file() {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
    None
}

fn doc_has_conversion_for(masked: &str, type_name: &str, field_ty: &str) -> bool {
    if super::action_conversion_conflict::doc_has_conflicting_conversion(masked, type_name, field_ty) {
        return true;
    }
    let file_defines_from_macro = masked.contains("macro_rules!") && (contains_word(masked, "From") || contains_word(masked, "TryFrom"));
    let mb = masked.as_bytes();
    let mut i = 0usize;
    while i < mb.len() {
        if mb[i] == b'!' && mb.get(i + 1).copied() != Some(b'=') {
            let prev = masked[..i].trim_end();
            let mac_name: String = prev.chars().rev().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect::<String>().chars().rev().collect();
            let mut k = i + 1;
            while k < mb.len() && mb[k].is_ascii_whitespace() {
                k += 1;
            }
            let end_m = match mb.get(k).copied() {
                Some(b'(') => skip_balanced(mb, k, b'(', b')'),
                Some(b'[') => skip_balanced(mb, k, b'[', b']'),
                Some(b'{') => skip_balanced(mb, k, b'{', b'}'),
                _ => None,
            };
            if let Some(em) = end_m {
                // A call naming the type converts to it if the macro says so by its name, or if this file's own
                // `macro_rules!` of that name writes a conversion (`tri!(… Visitor { … })` does not).
                let lower = mac_name.to_ascii_lowercase();
                let writes_from = lower.contains("from") || lower.contains("newtype") || (file_defines_from_macro && local_macro_writes_from(masked, &mac_name));
                if writes_from && contains_word(&masked[k..em], type_name) {
                    return true;
                }
                i = em;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// Whether a `macro_rules! name` in `masked` writes `From` or `TryFrom`; a body that cannot be read counts as one.
fn local_macro_writes_from(masked: &str, name: &str) -> bool {
    let mb = masked.as_bytes();
    masked.match_indices("macro_rules!").any(|(p, m)| {
        let Some((n, end)) = next_ident_token(masked, p + m.len()) else { return false };
        if n != name {
            return false;
        }
        let open = end + (masked[end..].len() - masked[end..].trim_start().len());
        let close = match mb.get(open).copied() {
            Some(b'{') => skip_balanced(mb, open, b'{', b'}'),
            Some(b'(') => skip_balanced(mb, open, b'(', b')'),
            Some(b'[') => skip_balanced(mb, open, b'[', b']'),
            _ => None,
        };
        close.is_none_or(|c| contains_word(&masked[open..c], "From") || contains_word(&masked[open..c], "TryFrom"))
    })
}

pub(crate) fn doc_already_implements_trait_for(masked_doc: &str, trait_kw: &str, type_name: &str) -> bool {
    let mb = masked_doc.as_bytes();
    let mut i = 0usize;
    while i + 4 < mb.len() {
        if &mb[i..i + 4] == b"impl" && (i == 0 || !is_ident_byte(mb[i - 1])) && !is_ident_byte(mb[i + 4]) {
            if let Some(bo) = masked_doc[i..].find('{') {
                let hdr = &masked_doc[i..i + bo];
                if contains_word(hdr, trait_kw) && has_keyword(hdr, "for") && contains_word(hdr, type_name) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// Whether the `!` at `bang` ends the name of a std macro that only evaluates its arguments as expressions at run
/// time (`assert!(f(x))`), so a call of a local closure in them compiles as the call of the function did. A
/// `macro_rules!` of the same name in the enclosing block is a local macro and is not trusted.
fn is_std_runtime_macro(masked: &str, block_masked: &str, bang: usize) -> bool {
    const RUNTIME: &[&str] = &[
        "assert",
        "assert_eq",
        "assert_ne",
        "debug_assert",
        "debug_assert_eq",
        "debug_assert_ne",
        "print",
        "println",
        "eprint",
        "eprintln",
        "format",
        "write",
        "writeln",
        "panic",
        "dbg",
        "vec",
    ];
    let head = masked[..bang].trim_end();
    let name = &head[head.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_').len()..];
    let path_prefix = head[..head.len() - name.len()].trim_end();
    let bare_or_std = !path_prefix.ends_with("::") || path_prefix.ends_with("std::") || path_prefix.ends_with("core::");
    RUNTIME.contains(&name) && bare_or_std && !block_masked.contains(&format!("macro_rules! {name}"))
}

/// Whether NAME is used after the nested fn where a closure cannot stand: in an attribute, an item, or the
/// arguments of a macro that is not a std run-time macro. `block_masked` is the whole enclosing block.
pub(crate) fn nested_fn_has_non_runtime_ref(after_masked: &str, block_masked: &str, name: &str) -> bool {
    let names = |part: &str| ridx_format::raw_names::places(part, name).next().is_some();
    let mb = after_masked.as_bytes();
    let mut i = 0usize;
    while i < mb.len() {
        if mb[i] == b'#' {
            let mut k = i + 1;
            if mb.get(k).copied() == Some(b'!') {
                k += 1;
            }
            while k < mb.len() && mb[k].is_ascii_whitespace() {
                k += 1;
            }
            if let Some(end_a) = skip_balanced(mb, k, b'[', b']') {
                if names(&after_masked[k..end_a]) {
                    return true;
                }
                i = end_a;
                continue;
            }
        }
        if mb[i] == b'!' && mb.get(i + 1).copied() != Some(b'=') {
            let mut k = i + 1;
            while k < mb.len() && mb[k].is_ascii_whitespace() {
                k += 1;
            }
            let end_m = match mb.get(k).copied() {
                Some(b'(') => skip_balanced(mb, k, b'(', b')'),
                Some(b'[') => skip_balanced(mb, k, b'[', b']'),
                Some(b'{') => skip_balanced(mb, k, b'{', b'}'),
                _ => None,
            };
            if let Some(em) = end_m {
                if names(&after_masked[k..em]) && !is_std_runtime_macro(after_masked, block_masked, i) {
                    return true;
                }
                i = em;
                continue;
            }
        }
        if mb[i].is_ascii_alphabetic() && (i == 0 || !is_ident_byte(mb[i - 1])) {
            if let Some((kw, after_kw)) = next_ident_token(after_masked, i) {
                if matches!(kw, "fn" | "const" | "static" | "struct" | "enum" | "union" | "trait" | "impl" | "type" | "mod") {
                    if let Some(term) = find_header_terminator(mb, after_kw) {
                        let end_item = if mb[term] == b'{' { skip_balanced(mb, term, b'{', b'}').unwrap_or(term + 1) } else { term + 1 };
                        if names(&after_masked[i..end_item]) {
                            return true;
                        }
                        i = end_item;
                        continue;
                    }
                }
                i = after_kw;
                continue;
            }
        }
        i += 1;
    }
    false
}

pub(crate) fn is_leaf_scope_without_macros(scope_masked: &str, name: &str) -> bool {
    if contains_word(scope_masked, "include") {
        return false;
    }
    let mb = scope_masked.as_bytes();
    let mut i = 0usize;
    while i < mb.len() {
        if mb[i] == b'!' && mb.get(i + 1).copied() != Some(b'=') {
            let mut k = i + 1;
            while k < mb.len() && mb[k].is_ascii_whitespace() {
                k += 1;
            }
            let end_m = match mb.get(k).copied() {
                Some(b'(') => skip_balanced(mb, k, b'(', b')'),
                Some(b'[') => skip_balanced(mb, k, b'[', b']'),
                Some(b'{') => skip_balanced(mb, k, b'{', b'}'),
                _ => None,
            };
            if let Some(em) = end_m {
                if ridx_format::raw_names::places(&scope_masked[k..em], name).next().is_some() {
                    return false;
                }
                i = em;
                continue;
            }
        }
        if i + 3 < mb.len() && &mb[i..i + 3] == b"mod" && (i == 0 || !is_ident_byte(mb[i - 1])) && !is_ident_byte(mb[i + 3]) {
            if let Some((_, after_n)) = next_ident_token(scope_masked, i + 3) {
                if scope_masked[after_n..].trim_start().starts_with(';') {
                    return false;
                }
            }
        }
        i += 1;
    }
    true
}
