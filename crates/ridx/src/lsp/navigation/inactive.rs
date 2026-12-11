/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Definitions in code this platform does not compile: an item under `#[cfg(target_os = "linux")]` on macOS, and the
//! modules only such code declares. Nothing there is compiled, so the index has no reference in it, and Ctrl+click on
//! `stream::Client::new()` in a Linux-only `main` did nothing (rust-analyzer gives nothing in inactive code either).
//! Such a name is looked up as in a crate that does not build here (see `unbuilt`): among the items of the workspace
//! files no unit compiles, which a check lists (`untracked_sources.txt` of the active variant), each file also a module
//! of its name.

use super::unbuilt::{self, Item, Unbuilt};
use ridx_syntax::TokenKind as T;
use serde_json::json;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

const MODULE: u64 = 2;

/// The definition of the name at 0-based `line`, 1-based character column `col` of `file_text`, the text of `file` in
/// the workspace at `root` whose active variant is `variant`: only in a file no unit compiles, or under a `cfg` this
/// platform does not meet.
pub(crate) fn definition(root: &Path, variant: &str, file: &Path, file_text: &str, line: usize, col: u32) -> Option<Value> {
    let list = applies(root, variant, file, file_text, line, col)?;
    let crates = [Unbuilt { package: String::new(), dir: root.to_path_buf(), items: items_of(&list) }];
    unbuilt::answer_for(&crates, file, file_text, line, col)
}

/// The listed files, when the position is in code this platform does not compile.
pub(crate) fn applies(root: &Path, variant: &str, file: &Path, file_text: &str, line: usize, col: u32) -> Option<Vec<PathBuf>> {
    let list_file = root.join("target/ridx/variants").join(variant).join(crate::indexer::direct::untracked::KNOWN);
    let list: Vec<PathBuf> = fs::read_to_string(list_file).ok()?.lines().map(PathBuf::from).collect();
    (list.iter().any(|f| f == file) || inactive_at(file_text, offset_of(file_text, line, col)?)).then_some(list)
}

/// A name of compiled code used from inactive code (an import of it, a type alias): its workspace definitions in the
/// index, one per place (each binary that compiles a shared module has its own copy), those whose path ends with the
/// module written before the name when any do.
pub(crate) fn from_index(ws: &ridx_format::WorkspaceIndex, file_text: &str, line: usize, col: u32) -> Option<Value> {
    // A word in a string, a comment or an attribute names nothing (review of PR #32).
    let offset = offset_of(file_text, line, col)?;
    if unbuilt::names_nothing_at(file_text, offset) {
        return None;
    }
    let (name, mut qualifier) = name_and_qualifier(file_text.split('\n').nth(line)?, col)?;
    if let Some(prefix) = use_prefix(file_text, ident_start(file_text, offset)) {
        qualifier = prefix;
    }
    // An import is no definition: the index has each `use` of the name too.
    let imports = [ridx_format::DefKind::Use, ridx_format::DefKind::ExternCrate];
    let found = ws.search_local_symbols(&name).into_iter().filter(|s| s.name == name && !imports.contains(&s.kind)).map(|s| Found {
        path: s.path.to_string(),
        file: s.resolved_path().display().to_string(),
        start: (s.span.start_line(), s.span.start_col()),
        end: (s.span.end_line(), s.span.end_col()),
    });
    let locations: Vec<Value> = pick(found.collect(), qualifier.last().map(String::as_str))
        .iter()
        .take(20)
        .map(|f| {
            // The index counts characters; the editor counts UTF-16 units (review of PR #32).
            let target = fs::read_to_string(&f.file).unwrap_or_default();
            let utf16 = |(line, col): (u32, u32)| {
                let text = target.split('\n').nth(line.saturating_sub(1) as usize).unwrap_or_default();
                text.chars().take(col.saturating_sub(1) as usize).map(char::len_utf16).sum::<usize>()
            };
            json!({ "uri": crate::lsp::protocol::path_to_uri(&f.file), "range": {
                "start": { "line": f.start.0.saturating_sub(1), "character": utf16(f.start) },
                "end": { "line": f.end.0.saturating_sub(1), "character": utf16(f.end) },
            } })
        })
        .collect();
    match locations.len() {
        0 => None,
        1 => locations.into_iter().next(),
        _ => Some(Value::Array(locations)),
    }
}

/// A definition the index has of a name: its path, file and 1-based start and end (line, column).
#[derive(Debug, Clone, PartialEq)]
struct Found {
    path: String,
    file: String,
    start: (u32, u32),
    end: (u32, u32),
}

/// One of each place; of those, the ones in module `module` (`metrics` of `server::metrics::frame_seen`) when any.
fn pick(found: Vec<Found>, module: Option<&str>) -> Vec<Found> {
    let mut seen = std::collections::HashSet::new();
    let unique: Vec<Found> = found.into_iter().filter(|f| seen.insert((f.file.clone(), f.start))).collect();
    let in_module: Vec<Found> = unique.iter().filter(|f| module.is_some_and(|m| f.path.rsplit("::").nth(1) == Some(m))).cloned().collect();
    if in_module.is_empty() {
        unique
    } else {
        in_module
    }
}

/// The start of the identifier at byte `offset`: the path before it does not hold part of it (review of PR #32).
fn ident_start(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].char_indices().rev().take_while(|&(_, c)| c.is_alphanumeric() || c == '_').last().map_or(offset, |(i, _)| i)
}

/// In a `use`, the path the name starting at byte `offset` is imported from, its groups opened (`server::metrics` of
/// `use crate::server::{metrics::{frame_seen, ...}}`), without `crate`, `self` and `super`; `None` outside one.
fn use_prefix(text: &str, offset: usize) -> Option<Vec<String>> {
    let tokens: Vec<_> = ridx_syntax::lex(&text[..offset]).into_iter().filter(|t| !matches!(t.kind, T::Whitespace | T::LineComment | T::BlockComment)).collect();
    // The `use` of this statement: no `;` or block brace of code after it.
    let start = tokens.iter().rposition(|t| t.kind == T::Use)?;
    if tokens[start..].iter().any(|t| t.kind == T::Semi) {
        return None;
    }
    let (mut groups, mut path): (Vec<Vec<String>>, Vec<String>) = (vec![Vec::new()], Vec::new());
    for t in &tokens[start + 1..] {
        match t.kind {
            T::Ident | T::RawIdent => path.push(t.text(text).to_string()),
            T::LBrace => {
                let mut prefix = groups.last().cloned().unwrap_or_default();
                prefix.append(&mut path);
                groups.push(prefix);
            }
            T::Comma => path.clear(),
            T::RBrace => {
                groups.pop();
                path.clear();
            }
            _ => {}
        }
    }
    let mut prefix = groups.pop()?;
    prefix.extend(path);
    prefix.retain(|s| !matches!(s.as_str(), "crate" | "self" | "super"));
    Some(prefix)
}

/// The identifier at 1-based character column `col` of `line`, and the path segments written right before it
/// (`server::metrics` of `crate::server::metrics::frame_seen`), without `crate`, `self` and `super`.
fn name_and_qualifier(line: &str, col: u32) -> Option<(String, Vec<String>)> {
    let chars: Vec<char> = line.chars().collect();
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let at = (col as usize).checked_sub(1)?.min(chars.len().checked_sub(1)?);
    let at = if !ident(chars[at]) && at > 0 && ident(chars[at - 1]) { at - 1 } else { at };
    if !ident(chars[at]) {
        return None;
    }
    let start = (0..=at).rev().take_while(|&i| ident(chars[i])).last()?;
    let end = (at..chars.len()).take_while(|&i| ident(chars[i])).last()? + 1;
    let before: String = chars[..start].iter().collect();
    let mut qualifier = Vec::new();
    let mut rest = before.as_str();
    while let Some(head) = rest.strip_suffix("::") {
        let seg_start = head.rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
        qualifier.insert(0, head[seg_start..].to_string());
        rest = &head[..seg_start];
    }
    qualifier.retain(|s| !matches!(s.as_str(), "crate" | "self" | "super" | ""));
    Some((chars[start..end].iter().collect(), qualifier))
}

/// The byte offset of 0-based `line`, 1-based character column `col`.
fn offset_of(text: &str, line: usize, col: u32) -> Option<usize> {
    let start = text.split_inclusive('\n').take(line).map(str::len).sum::<usize>();
    let rest = text.get(start..)?.split('\n').next()?;
    Some(start + rest.char_indices().nth((col as usize).saturating_sub(1)).map_or(rest.len(), |(b, _)| b))
}

/// The items of the listed files, each file also a module: `stream` of `node/stream.rs` in `node`, `node` of
/// `node/mod.rs` in the module above. A file is read again when it changed.
fn items_of(files: &[PathBuf]) -> Vec<Item> {
    type Cache = Mutex<HashMap<PathBuf, (SystemTime, Vec<Item>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    let (mut outline, mut modules) = (Vec::new(), Vec::new());
    for file in files {
        let Ok(mtime) = fs::metadata(file).and_then(|m| m.modified()) else { continue };
        if cache.get(file).is_none_or(|(at, _)| *at != mtime) {
            let Ok(text) = fs::read_to_string(file) else { continue };
            cache.insert(file.clone(), (mtime, unbuilt::file_items(file, &text)));
        }
        outline.extend(cache[file].1.iter().cloned());
        let (name, parent) = module_names(file);
        modules.push(Item { name, kind: MODULE, parent, file: file.clone(), range: json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } }) });
    }
    // A module that has its own file goes there, not to its `mod stream;` line in the module above; a crate root
    // (`main.rs`, `lib.rs` in `src`) declares the modules at the top (review of PR #32).
    // Only a declaration whose own backing file is listed goes: an inline `mod api { ... }`, or one in an unrelated
    // directory, stays (review of PR #32).
    let backed = |i: &Item| {
        let Some(dir) = i.file.parent() else { return false };
        let stem = i.file.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        let dir = if matches!(stem, "main" | "lib" | "mod") { dir.to_path_buf() } else { dir.join(stem) };
        files.iter().any(|f| *f == dir.join(format!("{}.rs", i.name)) || *f == dir.join(&i.name).join("mod.rs"))
    };
    outline.retain(|i| i.kind != MODULE || !backed(i));
    outline.extend(modules);
    outline
}

/// The module a file is, and the module it is declared in (empty at a crate's `src`).
fn module_names(file: &Path) -> (String, String) {
    let name = |p: Option<&Path>| p.and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or_default().to_string();
    let dir = file.parent();
    let (own, above) = match file.file_stem().and_then(|s| s.to_str()) {
        Some("mod") => (name(dir), dir.and_then(Path::parent)),
        stem => (stem.unwrap_or_default().to_string(), dir),
    };
    let parent = name(above);
    (own, if parent == "src" { String::new() } else { parent })
}

/// Whether byte `offset` of `text` lies in an item under a `cfg` this platform does not meet: the item it is in, or
/// any item around it.
pub(crate) fn inactive_at(text: &str, offset: usize) -> bool {
    let tokens: Vec<_> = ridx_syntax::lex(text).into_iter().filter(|t| !matches!(t.kind, T::Whitespace | T::LineComment | T::BlockComment)).collect();
    let Some(mut end) = tokens.iter().position(|t| t.end as usize > offset) else { return false };
    loop {
        // The block around `end`, and the item that block belongs to.
        let mut depth = 0u32;
        let open = (0..end).rev().find(|&j| match tokens[j].kind {
            T::RBrace => {
                depth += 1;
                false
            }
            T::LBrace if depth > 0 => {
                depth -= 1;
                false
            }
            T::LBrace => true,
            _ => false,
        });
        // Commas part fields and variants only in the body of a `struct`, `enum` or `union`, not a `where` clause.
        let fields = open.is_some_and(|o| {
            let header = (0..o).rev().take_while(|&j| !matches!(tokens[j].kind, T::Semi | T::LBrace | T::RBrace));
            header.into_iter().any(|j| matches!(tokens[j].kind, T::Struct | T::Enum) || matches!(tokens[j].text(text), "union" | "match"))
        });
        let start = item_start(&tokens, open.map_or(0, |o| o + 1), end, fields);
        if cfgs(text, &tokens[start..end]).any(|c| c == Some(false)) {
            return true;
        }
        let Some(open) = open else { return false };
        end = open;
    }
}

/// Where the item holding token `end` starts in the block whose tokens start at `from`: past the last `;`, `,` or
/// closed `{...}` there outside any `(...)`, `[...]` or `<...>`, so `[u8; 4]` in a signature does not end it and a
/// sibling field's attributes are not its own (review of PR #32).
fn item_start(tokens: &[ridx_syntax::Token], from: usize, end: usize, commas: bool) -> usize {
    let (mut start, mut depth) = (from, 0u32);
    for j in from..end {
        match tokens[j].kind {
            T::Semi if depth == 0 => start = j + 1,
            T::Comma if depth == 0 && commas => start = j + 1,
            T::LParen | T::LBracket | T::LBrace | T::Lt => depth += 1,
            // `->` and `=>` close nothing.
            T::Gt if j > 0 && matches!(tokens[j - 1].kind, T::Minus | T::Eq) && tokens[j - 1].end == tokens[j].start => {}
            T::RBrace if depth == 1 => {
                depth = 0;
                start = j + 1;
            }
            T::RParen | T::RBracket | T::RBrace | T::Gt => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    start
}

/// The predicates of the `#[cfg(...)]` attributes among `tokens`, evaluated for this platform (`None`: not known here).
fn cfgs<'a>(text: &'a str, tokens: &'a [ridx_syntax::Token]) -> impl Iterator<Item = Option<bool>> + 'a {
    (0..tokens.len()).filter_map(move |i| {
        let at = |k: usize, kind: T| tokens.get(k).is_some_and(|t| t.kind == kind);
        let cfg = at(i, T::Hash) && at(i + 1, T::LBracket) && at(i + 2, T::Ident) && tokens[i + 2].text(text) == "cfg" && at(i + 3, T::LParen);
        cfg.then(|| {
            let mut pos = i + 4;
            eval(text, tokens, &mut pos)
        })
    })
}

/// The predicate starting at `pos`; `pos` ends past it.
fn eval(text: &str, tokens: &[ridx_syntax::Token], pos: &mut usize) -> Option<bool> {
    let word = tokens.get(*pos)?.text(text).to_string();
    *pos += 1;
    let kind = |k: usize| tokens.get(k).map(|t| t.kind);
    if kind(*pos) == Some(T::Eq) && kind(*pos + 1) == Some(T::Str) {
        let value = tokens[*pos + 1].text(text).trim_matches('"').to_string();
        *pos += 2;
        return match word.as_str() {
            "target_os" => Some(value == std::env::consts::OS),
            "target_family" => Some(value == std::env::consts::FAMILY),
            "target_arch" => Some(value == std::env::consts::ARCH),
            _ => None,
        };
    }
    if kind(*pos) != Some(T::LParen) {
        return match word.as_str() {
            "unix" => Some(cfg!(unix)),
            "windows" => Some(cfg!(windows)),
            _ => None,
        };
    }
    *pos += 1;
    let mut parts = Vec::new();
    while kind(*pos).is_some_and(|k| k != T::RParen) {
        parts.push(eval(text, tokens, pos));
        if kind(*pos) == Some(T::Comma) {
            *pos += 1;
        } else if kind(*pos) != Some(T::RParen) {
            return None;
        }
    }
    *pos += 1;
    match word.as_str() {
        "not" => parts.first().copied().flatten().map(|v| !v),
        "all" if parts.contains(&Some(false)) => Some(false),
        "all" => parts.iter().all(|p| *p == Some(true)).then_some(true),
        "any" if parts.contains(&Some(true)) => Some(true),
        "any" => parts.iter().all(|p| *p == Some(false)).then_some(false),
        _ => None,
    }
}

#[cfg(test)]
#[path = "inactive_tests.rs"]
mod tests;
