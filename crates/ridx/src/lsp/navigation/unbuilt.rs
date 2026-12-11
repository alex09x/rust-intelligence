/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Definitions in the dependencies that do not build on this platform. The driver compiles an empty stand-in for such a
//! crate (a Linux-only one opened on macOS: its `compile_error!` stops the compiler), so nothing its dependents name
//! from it has a reference, and Ctrl+click on `orders.recv_detailed()` did nothing. The crate's sources are read
//! instead, and the item of the name under the cursor is the answer, as rust-analyzer finds it without compiling: a
//! method after a `.`, an item of the type before a `::`, else any item of that name. An older version of the crate
//! that built (another dependency's) is in the index; its definitions are not the ones this code uses.

use crate::lsp::protocol::path_to_uri;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const METHOD: u64 = 6;
const FIELD: u64 = 8;
const FUNCTION: u64 = 12;

/// An item read from the source of a crate that does not build here: its name, LSP symbol kind, the item it is in
/// (`impl<T> Ring<T>`, a trait, an enum), and where its name is (0-based, as the outline gives it).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Item {
    pub(crate) name: String,
    pub(crate) kind: u64,
    pub(crate) parent: String,
    pub(crate) file: PathBuf,
    pub(crate) range: Value,
}

/// A crate that stands in empty: its package name and version, where its sources are, and their items.
#[derive(Debug)]
pub(crate) struct Unbuilt {
    pub(crate) package: String,
    pub(crate) dir: PathBuf,
    pub(crate) items: Vec<Item>,
}

/// The unbuilt crates of each workspace, with when they were read: the stand-ins and Cargo.lock are looked at again
/// after a minute.
type Cache = Mutex<HashMap<PathBuf, (Instant, Arc<Vec<Unbuilt>>)>>;
static CACHE: OnceLock<Cache> = OnceLock::new();

/// The definition of the name at 1-based character column `col` of `line`, in a file of the workspace at `root` whose
/// text is `file_text`, read from the crates that stand in empty there; several when the name does not tell them apart.
/// Only a file that names one of those crates in a path asks them, or a file of one of them (gone to from a definition
/// there), whose own items come first.
pub(crate) fn definition(root: &Path, file: &Path, file_text: &str, line: usize, col: u32) -> Option<Value> {
    answer_for(&unbuilt(root), file, file_text, line, col)
}

/// The answer at 0-based `line`, 1-based character column `col` of `file_text`, the text of `file`. A word in a string, a
/// comment or an attribute (`"invalid symbol"`, `#[serde(default)]`) names nothing.
pub(crate) fn answer_for(crates: &[Unbuilt], file: &Path, file_text: &str, line: usize, col: u32) -> Option<Value> {
    let home = crates.iter().position(|c| file.starts_with(&c.dir));
    if home.is_none() && !crates.iter().any(|c| file_text.contains(&format!("{}::", c.package.replace('-', "_")))) {
        return None;
    }
    let start = file_text.split_inclusive('\n').take(line).map(str::len).sum::<usize>();
    let text = file_text[start..].split('\n').next()?;
    let offset = start + text.char_indices().nth((col as usize).saturating_sub(1)).map_or(text.len(), |(b, _)| b);
    if names_nothing_at(file_text, offset) {
        return None;
    }
    answer(crates, home, file_text, text, col)
}

/// The type an item is a member of: `Ring` of `impl<T> Ring<T>` and of `impl Trait for Ring`, else the parent itself.
fn member_of(parent: &str) -> &str {
    let Some(rest) = parent.strip_prefix("impl") else { return parent };
    let rest = rest.rsplit_once(" for ").map_or(rest, |(_, ty)| ty);
    // Past the impl's own generic parameters: the type is the first name after them.
    let mut depth = 0i32;
    let start = rest.char_indices().find(|&(_, c)| {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ => {}
        }
        depth == 0 && (c.is_alphabetic() || c == '_')
    });
    let rest = start.map_or("", |(i, _)| &rest[i..]);
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).unwrap_or(rest.len());
    rest[..end].rsplit("::").next().unwrap_or_default()
}

/// Of several members named alike, those of a type `file_text` names: on `event.asset_id` with `MarketEvent` in the
/// file, its field rather than a field of the same name in a type the file never names.
fn of_named_types<'a>(items: Vec<&'a Item>, file_text: &str) -> Vec<&'a Item> {
    if items.len() < 2 {
        return items;
    }
    let named: Vec<&'a Item> = items.iter().copied().filter(|i| names_word(file_text, member_of(&i.parent))).collect();
    if named.is_empty() {
        items
    } else {
        named
    }
}

/// Whether byte `offset` of `text` is in a literal, a comment or an attribute.
pub(crate) fn names_nothing_at(text: &str, offset: usize) -> bool {
    use ridx_syntax::TokenKind as T;
    let tokens = ridx_syntax::lex(text);
    let Some(i) = ridx_syntax::token_at(&tokens, offset as u32) else { return false };
    if matches!(tokens[i].kind, T::LineComment | T::BlockComment | T::Char | T::Byte | T::Str | T::RawStr | T::ByteStr | T::RawByteStr | T::CStr | T::RawCStr) {
        return true;
    }
    let before = |j: usize| (0..j).rev().find(|&k| !matches!(tokens[k].kind, T::Whitespace | T::LineComment | T::BlockComment));
    // The unmatched `[` before the token, if `#` or `#!` opens it.
    let mut depth = 0u32;
    for j in (0..i).rev() {
        match tokens[j].kind {
            T::RBracket => depth += 1,
            T::LBracket if depth > 0 => depth -= 1,
            T::LBracket => {
                let opener = before(j).map(|k| if tokens[k].kind == T::Bang { before(k) } else { Some(k) }).unwrap_or_default();
                return opener.is_some_and(|k| tokens[k].kind == T::Hash);
            }
            T::Semi | T::LBrace | T::RBrace if depth == 0 => return false,
            _ => {}
        }
    }
    false
}

/// Whether `path`, the index's answer, lies in another version of a crate that stands in empty here.
pub(crate) fn in_other_version(root: &Path, path: &Path) -> bool {
    other_version(&unbuilt(root), path)
}

pub(crate) fn other_version(crates: &[Unbuilt], path: &Path) -> bool {
    if crates.is_empty() || crates.iter().any(|c| path.starts_with(&c.dir)) {
        return false;
    }
    // `<name>-<version>` in the registry, `<name>-<hash>/<rev>` among git checkouts.
    path.ancestors().filter_map(|a| a.file_name()?.to_str()).any(|dir| crates.iter().any(|c| dir.strip_prefix(&c.package).is_some_and(|rest| rest.starts_with('-'))))
}

/// The items named at `col` of `line` in `crates`; those of crate `home` (the one whose file this is) when it has any.
pub(crate) fn answer(crates: &[Unbuilt], home: Option<usize>, file_text: &str, line: &str, col: u32) -> Option<Value> {
    let (name, context) = name_at(line, col)?;
    fn prefer<'a>(items: Vec<&'a Item>, dir: Option<&Path>) -> Vec<&'a Item> {
        let own: Vec<&'a Item> = items.iter().copied().filter(|i| dir.is_some_and(|d| i.file.starts_with(d))).collect();
        if own.is_empty() {
            items
        } else {
            own
        }
    }
    let home_dir = home.map(|h| crates[h].dir.as_path());
    let named = crates.iter().flat_map(|c| c.items.iter().map(move |i| (c, i))).filter(|(_, i)| i.name == name);
    let found: Vec<&Item> = match &context {
        Context::Method => of_named_types(named.map(|(_, i)| i).filter(|i| matches!(i.kind, METHOD | FUNCTION) && !i.parent.is_empty()).collect(), file_text),
        // `self.inner`: a field of a type, in the crate whose file this is first.
        Context::Field => of_named_types(prefer(named.map(|(_, i)| i).filter(|i| i.kind == FIELD && !i.parent.is_empty()).collect(), home_dir), file_text),
        // The crate's own name before `::`: an item at the top of that crate; `private::Slot`: one at the top of that module's file;
        // `Ring::<T>::builder`: one in `impl Ring`.
        Context::Of(ty) => named
            .filter(|(c, i)| match c.package.replace('-', "_") == *ty {
                true => i.parent.is_empty(),
                false => names_word(&i.parent, ty) || (i.parent.is_empty() && module_of(&i.file) == Some(ty.as_str())),
            })
            .map(|(_, i)| i)
            .collect(),
        // An item: a module, type, trait, function, constant or variant, not a field or a local.
        Context::Bare => prefer(named.map(|(_, i)| i).filter(|i| matches!(i.kind, 2 | 5 | 10 | 11 | 12 | 14 | 22 | 23 | 26)).collect(), home_dir),
    };
    let locations: Vec<Value> = found.iter().take(20).map(|i| json!({ "uri": path_to_uri(&i.file.to_string_lossy()), "range": i.range })).collect();
    match locations.len() {
        0 => None,
        1 => locations.into_iter().next(),
        _ => Some(Value::Array(locations)),
    }
}

#[derive(Debug, PartialEq)]
enum Context {
    /// After a `.` and before `(`: a method.
    Method,
    /// After a `.`, not called: a field.
    Field,
    /// After `Type::` (generic arguments skipped): an item of that type.
    Of(String),
    Bare,
}

/// The identifier at 1-based character column `col` of `line`, and what comes before it.
fn name_at(line: &str, col: u32) -> Option<(String, Context)> {
    let chars: Vec<char> = line.chars().collect();
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut at = (col as usize).checked_sub(1)?.min(chars.len().checked_sub(1)?);
    if !ident(chars[at]) && at > 0 && ident(chars[at - 1]) {
        at -= 1;
    }
    if !ident(chars[at]) {
        return None;
    }
    let start = (0..=at).rev().take_while(|&i| ident(chars[i])).last()?;
    let end = (at..chars.len()).take_while(|&i| ident(chars[i])).last()? + 1;
    let name: String = chars[start..end].iter().collect();
    if name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    let before: String = chars[..start].iter().collect();
    let before = before.trim_end();
    let after: String = chars[end..].iter().collect();
    let called = after.trim_start().starts_with('(') || after.starts_with("::");
    let context = if before.ends_with('.') && !before.ends_with("..") {
        if called {
            Context::Method
        } else {
            Context::Field
        }
    } else if let Some(path) = before.strip_suffix("::") {
        let ty = last_segment(path);
        if ty.is_empty() {
            Context::Bare
        } else {
            Context::Of(ty)
        }
    } else {
        Context::Bare
    };
    Some((name, context))
}

/// The last segment of the path `path` ends with, its generic arguments (`Ring::<Event>`) left out.
fn last_segment(path: &str) -> String {
    let mut plain = String::new();
    let mut depth = 0u32;
    for c in path.chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
    }
    let plain = plain.trim_end().trim_end_matches("::");
    plain.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or_default().to_string()
}

/// The module a file is: `private` for `private.rs` and `private/mod.rs`.
fn module_of(file: &Path) -> Option<&str> {
    match file.file_stem()?.to_str()? {
        "mod" => file.parent()?.file_name()?.to_str(),
        stem => Some(stem),
    }
}

/// Whether `text` holds `word` as a whole word (`impl<T> Ring<T>` holds `Ring`).
fn names_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric() || c == '_') && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

fn unbuilt(root: &Path) -> Arc<Vec<Unbuilt>> {
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, crates)) = cache.lock().unwrap().get(root) {
        if at.elapsed() < Duration::from_secs(60) {
            return crates.clone();
        }
    }
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")));
    let crates = Arc::new(home.map(|h| read_unbuilt(root, &h)).unwrap_or_default());
    cache.lock().unwrap().insert(root.to_path_buf(), (Instant::now(), crates.clone()));
    crates
}

/// The crates of the workspace at `root` that stand in empty, found in Cargo.lock under `cargo_home`; a version the
/// index has a shard of built, and is not one of them.
pub(crate) fn read_unbuilt(root: &Path, cargo_home: &Path) -> Vec<Unbuilt> {
    let stand_ins = crate::indexer::stand_ins::active(&root.join("target/ridx_cargo"));
    if stand_ins.is_empty() {
        return Vec::new();
    }
    let indexed: HashSet<(String, String)> = fs::read(root.join("target/ridx/ridx_manifest.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .map(|m| {
            m["dependency_shards"].as_array().into_iter().flatten().filter_map(|d| Some((d["name"].as_str()?.replace('-', "_"), d["version"].as_str()?.to_string()))).collect()
        })
        .unwrap_or_default();
    let lock = fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default();
    let mut out = Vec::new();
    for (package, version, source) in lock_packages(&lock) {
        let crate_name = package.replace('-', "_");
        if !stand_ins.contains(&crate_name) || indexed.contains(&(crate_name, version.clone())) {
            continue;
        }
        if let Some(dir) = package_dir(cargo_home, &package, &version, &source) {
            let items = read_items(&dir);
            out.push(Unbuilt { package, dir, items });
        }
    }
    out
}

/// The `[[package]]` entries of a Cargo.lock: name, version and source.
fn lock_packages(lock: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for block in lock.split("[[package]]").skip(1) {
        let field = |key: &str| block.lines().find_map(|l| l.strip_prefix(key)?.trim().strip_prefix('=')?.trim().strip_prefix('"')?.strip_suffix('"').map(str::to_string));
        if let (Some(name), Some(version)) = (field("name"), field("version")) {
            out.push((name, version, field("source").unwrap_or_default()));
        }
    }
    out
}

/// Where Cargo unpacked a package: `registry/src/<index>/<name>-<version>`, or the checkout of its revision under
/// `git/checkouts/<name>-<hash>/<rev>` (the package's own directory within it).
fn package_dir(cargo_home: &Path, name: &str, version: &str, source: &str) -> Option<PathBuf> {
    if source.starts_with("registry+") || source.starts_with("sparse+") {
        return fs::read_dir(cargo_home.join("registry/src")).ok()?.flatten().map(|e| e.path().join(format!("{name}-{version}"))).find(|d| d.is_dir());
    }
    let rev = source.strip_prefix("git+")?.rsplit_once('#')?.1;
    let short = rev.get(..7)?;
    let checkouts = cargo_home.join("git/checkouts");
    let checkout =
        fs::read_dir(&checkouts).ok()?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&format!("{name}-"))).map(|e| e.path().join(short)).find(|d| d.is_dir())?;
    // The package's own `Cargo.toml` within the checkout (a repository may hold a workspace).
    let mut stack = vec![(checkout, 0)];
    while let Some((dir, depth)) = stack.pop() {
        let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
        if manifest.lines().any(|l| l.split_once('=').is_some_and(|(k, v)| k.trim() == "name" && v.trim().trim_matches('"') == name)) {
            return Some(dir);
        }
        if depth < 2 {
            stack.extend(
                fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir() && !p.ends_with(".git") && !p.ends_with("target"))
                    .map(|p| (p, depth + 1)),
            );
        }
    }
    None
}

/// The items of the library's `.rs` files under `dir`, from each file's outline: no build script, test, example or
/// bench (an `io-uring` build script's `main` is not what a `main` in this code means).
fn read_items(dir: &Path) -> Vec<Item> {
    let mut items = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for path in fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path()) {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if path.is_dir() {
                if !matches!(name, "target" | ".git" | "tests" | "examples" | "benches") {
                    stack.push(path);
                }
            } else if path.extension().is_some_and(|x| x == "rs") && !(d == dir && name == "build.rs") {
                if let Ok(text) = fs::read_to_string(&path) {
                    flatten(&crate::lsp::symbols::document_symbol_tree::document_symbols(&text), "", &path, &mut items);
                }
            }
        }
    }
    items
}

/// The items of one file of text `text`, from its outline.
pub(crate) fn file_items(file: &Path, text: &str) -> Vec<Item> {
    let mut items = Vec::new();
    flatten(&crate::lsp::symbols::document_symbol_tree::document_symbols(text), "", file, &mut items);
    items
}

fn flatten(symbols: &Value, parent: &str, file: &Path, out: &mut Vec<Item>) {
    for s in symbols.as_array().into_iter().flatten() {
        let name = s["name"].as_str().unwrap_or_default();
        out.push(Item { name: name.to_string(), kind: s["kind"].as_u64().unwrap_or(0), parent: parent.to_string(), file: file.to_path_buf(), range: s["selectionRange"].clone() });
        flatten(&s["children"], name, file, out);
    }
}

#[cfg(test)]
#[path = "unbuilt_tests.rs"]
mod tests;
