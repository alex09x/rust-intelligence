/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A completed macro, inserted as a call with the brackets that its docs and its uses are written with: `println!($0)`, `vec![$0]`,
//! `thread_local! {$0}`. One of an attribute or a `derive` has no call and is offered where it can be written.

use super::completion_call::client;
use super::completion_edits::{item_decl, set_main_edit, EditSite, Word, DECL_KEY};
use super::completion_keywords::KEYWORD_KIND;
use super::fn_params::decl_line_near;
use crate::lsp::editing::action_parse::mask_comments_and_strings;
use crate::lsp::protocol::{lsp_completion_kind, MACRO_KIND};
use ridx_format::{raw_names, DefKind};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// LSP `CompletionItemKind.Function`, rust-analyzer's kind for a macro.
const FUNCTION_KIND: u64 = 3;
/// That of a trait.
const INTERFACE_KIND: u64 = 8;
const MODULE_KIND: u64 = 9;

/// What a macro is written as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sort {
    Call,
    Attribute,
    Derive,
    /// No macro: a function that takes tokens.
    Function,
}

/// How often a macro is called with `{}`, `[]` and `()`.
type Votes = [usize; 3];

/// What the declaration of a macro tells about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Declared {
    /// What it is declared with, as rust-analyzer shows it before the name.
    keyword: &'static str,
    sort: Sort,
    in_docs: Votes,
    in_file: Votes,
}

/// Where a name is typed, for what it can be a macro of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Around {
    Code,
    /// `#[na¦]`
    Attribute,
    /// `#[derive(Na¦)]`
    Derive,
    /// `#[name(na¦)]`: the attribute takes what it likes.
    Arguments,
}

/// What the brackets around the end of `code`, a text without comments and strings, make of the name there.
fn around(code: &str) -> Around {
    let (mut closed, mut list) = (0usize, None);
    for (at, c) in code.char_indices().rev() {
        match c {
            ')' | ']' | '}' => closed += 1,
            '(' | '[' | '{' if closed > 0 => closed -= 1,
            '[' => {
                let before = code[..at].trim_end();
                let is_attribute = before.ends_with('#') || before.strip_suffix('!').is_some_and(|before| before.trim_end().ends_with('#'));
                return match list {
                    _ if !is_attribute => Around::Code,
                    None | Some("cfg_attr") => Around::Attribute,
                    Some("derive" | "derive_const") => Around::Derive,
                    Some(_) => Around::Arguments,
                };
            }
            '(' if list.is_none() => {
                let name = raw_names::path_before(code, at).unwrap_or_default();
                list = Some(name.rsplit("::").next().unwrap_or_default());
            }
            '(' => {}
            '{' | ';' => return Around::Code,
            _ => {}
        }
    }
    Around::Code
}

/// The completion kind of an item. Procedural macros are functions in the index: one of another crate that takes tokens can be a macro,
/// as [`settle`] finds out.
pub(super) fn kind_of(kind: DefKind, signature: Option<&str>, is_of_another_crate: bool) -> u32 {
    let is_macro = kind == DefKind::Fn && is_of_another_crate && signature.is_some_and(|signature| signature.starts_with("fn(proc_macro::TokenStream"));
    lsp_completion_kind(if is_macro { DefKind::Macro } else { kind })
}

/// A list that gets no edits, with a kind for its macros that the protocol has.
pub(super) fn without_edits(mut response: Value) -> Value {
    for item in response["items"].as_array_mut().into_iter().flatten().filter(|item| item["kind"] == MACRO_KIND) {
        item["kind"] = json!(FUNCTION_KIND);
    }
    response
}

/// Gives the macros of `items` their edits, and leaves out those that cannot stand where the word is typed. Before a `!` nothing
/// but a macro can.
pub(super) fn settle(items: &mut Vec<Value>, site: &EditSite<'_>, word: &Word) {
    let around = around(site.above);
    items.retain_mut(|item| {
        let name = item["insertText"].as_str().or(item["label"].as_str()).unwrap_or_default().to_string();
        let declared_as = item["data"][DECL_KEY]["name"].as_str().unwrap_or(&name).to_string();
        let declared = (item["kind"] == MACRO_KIND).then(|| {
            item["kind"] = json!(FUNCTION_KIND);
            let known = item_decl(item).and_then(|(file, line)| declared_at(site, Path::new(&file), line, raw_names::of_token(&declared_as)));
            known.unwrap_or(Declared { keyword: "macro", sort: Sort::Call, in_docs: [0; 3], in_file: [0; 3] })
        });
        let Some(declared) = declared.filter(|declared| declared.sort != Sort::Function) else {
            // A path can lead to an attribute, and the trait of a derive has its name.
            let can_stand = match around {
                Around::Attribute => item["kind"] == MODULE_KIND || item["kind"] == KEYWORD_KIND,
                Around::Derive => item["kind"] == MODULE_KIND || item["kind"] == KEYWORD_KIND || item["kind"] == INTERFACE_KIND,
                Around::Code | Around::Arguments => true,
            };
            return can_stand && !word.is_before_bang;
        };
        item["detail"] = json!(format!("{} {name}", declared.keyword));
        if item["labelDetails"]["description"].is_string() {
            item["labelDetails"]["description"] = item["detail"].clone();
        }
        let can_stand = match declared.sort {
            // The function of a derive has a name that no other crate knows.
            Sort::Derive if declared.keyword == "proc_macro" && declared_as == name => false,
            _ if site.in_use_item => true,
            Sort::Attribute => around == Around::Attribute,
            Sort::Derive => around == Around::Derive,
            Sort::Call | Sort::Function => !matches!(around, Around::Attribute | Around::Derive),
        };
        if can_stand && declared.sort == Sort::Call && !site.in_use_item && !word.is_before_bang {
            call_edit(item, site, word, &name, &declared);
        } else {
            set_main_edit(item, site, word, name, false);
        }
        can_stand
    });
    if around == Around::Derive {
        // A trait stands there for a derive that is not known by itself.
        let derives: HashSet<String> = items.iter().filter(|item| item["kind"] == FUNCTION_KIND).filter_map(|item| item["label"].as_str().map(str::to_string)).collect();
        items.retain(|item| item["kind"] != INTERFACE_KIND || !item["label"].as_str().is_some_and(|label| derives.contains(label)));
    }
}

fn call_edit(item: &mut Value, site: &EditSite<'_>, word: &Word, name: &str, declared: &Declared) {
    let shown = raw_names::shown(name);
    let is_any = |votes: &Votes| votes.iter().any(|&count| count > 0);
    let here = || votes(site.doc_text, name);
    let votes = [declared.in_docs, here(), declared.in_file].into_iter().find(is_any).unwrap_or_default();
    // Of two that are written as often, the later.
    let (_, (open, close)) = votes.into_iter().zip([(" {", "}"), ("[", "]"), ("(", ")")]).max_by_key(|&(count, _)| count).unwrap_or((0, ("(", ")")));
    // A block can follow what is typed (`if name¦ {`), for a macro that is not called with braces.
    let is_bracketed = word.bracket.is_some_and(|bracket| bracket != '{' || open == " {");
    let has_brackets = client().snippets && !is_bracketed;
    item["label"] = json!(if has_brackets { format!("{shown}!{open}…{close}") } else { format!("{shown}!") });
    item["filterText"] = json!(format!("{shown}!"));
    let text = if has_brackets { format!("{name}!{open}$0{close}") } else { format!("{name}!") };
    set_main_edit(item, site, word, text, has_brackets);
}

/// How the calls of `name` in `text` are written.
fn votes(text: &str, name: &str) -> Votes {
    let mut votes = [0; 3];
    for place in raw_names::places(text, raw_names::of_token(name)) {
        let bracket = text[place.end..].strip_prefix('!').and_then(|rest| rest.trim_start().chars().next());
        if let Some(n) = bracket.and_then(|bracket| ['{', '[', '('].iter().position(|&open| open == bracket)) {
            votes[n] += 1;
        }
    }
    votes
}

/// What the text says of the macro `name` declared from its 1-based `line` on.
fn declared_in(text: &str, line: u32, name: &str) -> Option<Declared> {
    let line = decl_line_near(text, line, name).unwrap_or(line);
    let declaration = text.lines().nth((line as usize).checked_sub(1)?)?;
    let has_word = |word: &str| raw_names::keywords(declaration, word).next().is_some();
    let (keyword, sort) = match declaration.contains("$item:item") {
        _ if has_word("fn") => ("proc_macro", sort_of_function(text, line)),
        _ if !has_word("macro") => ("macro_rules!", Sort::Call),
        // `pub macro Debug($item:item) { /* compiler built-in */ }`
        true if name.starts_with(char::is_uppercase) => ("macro", Sort::Derive),
        true => ("macro", Sort::Attribute),
        false => ("macro", Sort::Call),
    };
    let docs = super::completion_docs::doc_comment_above(text, line).unwrap_or_default();
    Some(Declared { keyword, sort, in_docs: votes(&docs, name), in_file: votes(text, name) })
}

/// What its attributes make of the function that is declared in the 1-based `line` of `text`.
fn sort_of_function(text: &str, line: u32) -> Sort {
    let code = mask_comments_and_strings(text);
    let start: usize = code.split_inclusive('\n').take(line as usize - 1).map(str::len).sum();
    let Some(at) = raw_names::keywords(&code[start..], "fn").next() else { return Sort::Function };
    let mut before = &code[..start + at];
    // Between the last attribute and the `fn` stands `pub` or the like, which has no brackets, and between two attributes nothing.
    while let Some(end) = before.rfind(['[', ']', '{', '}', ';']).filter(|&end| before[end..].starts_with(']')) {
        let mut depth = 0usize;
        let open = before[..=end].char_indices().rev().find(|&(_, c)| {
            match c {
                ']' => depth += 1,
                '[' => depth -= 1,
                _ => {}
            }
            depth == 0
        });
        let Some((open, head)) = open.and_then(|(open, _)| Some((open, before[..open].trim_end().strip_suffix('#')?))) else { break };
        match before[open + 1..end].split(['(', '=']).next().unwrap_or_default().trim() {
            "proc_macro" => return Sort::Call,
            "proc_macro_attribute" => return Sort::Attribute,
            "proc_macro_derive" => return Sort::Derive,
            _ => before = head,
        }
    }
    Sort::Function
}

fn declared_at(site: &EditSite<'_>, file: &Path, line: u32, name: &str) -> Option<Declared> {
    if file == site.file {
        declared_in(site.doc_text, line, name)
    } else {
        declared_on_disk(file, line, name)
    }
}

type Key = (PathBuf, u32, String);
type Stamp = (Option<SystemTime>, u64);
type Known = Mutex<HashMap<Key, (Stamp, Option<Declared>)>>;

/// [`declared_in`] for a file on disk, kept until the file changes.
fn declared_on_disk(file: &Path, line: u32, name: &str) -> Option<Declared> {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    let known = || KNOWN.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    let meta = std::fs::metadata(file).ok()?;
    let (stamp, key) = ((meta.modified().ok(), meta.len()), (file.to_path_buf(), line, name.to_string()));
    if let Some(&(_, declared)) = known().get(&key).filter(|(of, _)| *of == stamp) {
        return declared;
    }
    let declared = declared_in(&std::fs::read_to_string(file).ok()?, line, name);
    let mut known = known();
    if known.len() >= 8192 {
        known.clear();
    }
    known.insert(key, (stamp, declared));
    declared
}

#[cfg(test)]
#[path = "tests/completion_macro_tests.rs"]
mod tests;
