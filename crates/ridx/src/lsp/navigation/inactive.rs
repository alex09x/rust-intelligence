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
    let list_file = root.join("target/ridx/variants").join(variant).join(crate::indexer::direct::untracked::KNOWN);
    let list: Vec<PathBuf> = fs::read_to_string(list_file).ok()?.lines().map(PathBuf::from).collect();
    if !list.iter().any(|f| f == file) && !inactive_at(file_text, offset_of(file_text, line, col)?) {
        return None;
    }
    let crates = [Unbuilt { package: String::new(), dir: root.to_path_buf(), items: items_of(&list) }];
    unbuilt::answer_for(&crates, file, file_text, line, col)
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
    // A module that has its own file goes there, not to its `mod stream;` line in the module above.
    outline.retain(|i| i.kind != MODULE || !modules.iter().any(|m| m.name == i.name && m.parent == module_names(&i.file).0));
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
        // The item `end` is in: past the last `;`, `{` or `}` before it.
        let start = (0..end).rev().find(|&j| matches!(tokens[j].kind, T::Semi | T::LBrace | T::RBrace)).map_or(0, |j| j + 1);
        if cfgs(text, &tokens[start..end]).any(|c| c == Some(false)) {
            return true;
        }
        // Out to the block around it, and the item that block belongs to.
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
        let Some(open) = open else { return false };
        end = open;
    }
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
