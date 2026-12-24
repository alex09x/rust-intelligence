/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What accepting a completion item writes, the way rust-analyzer writes it: a function or method is inserted as a
//! call (`len()$0`, `push_str(${1:string})$0`, see [`completion_call`]), a postfix snippet rewrites its receiver
//! (`s.dbg` → `dbg!(s)`). The list builders decide which items exist, marking where each function is declared;
//! this pass gives each item its edit. The main edit replaces the word being typed, and the receiver a postfix snippet
//! consumes, which may start on a line above, is removed by an additional edit.
//!
//! [`completion_call`]: super::completion_call

use super::completion_call::{call_edit, client, set_text_mode};
use super::completion_receiver::{indent_at, receiver_of, Receiver};
use super::fn_params::{params_in, params_on_disk, FnParams};
use crate::live::Place;
use ridx_format::raw_names;
use serde_json::{json, Value};
use std::path::Path;

const METHOD_KIND: u64 = 2;
const FUNCTION_KIND: u64 = 3;
const SNIPPET_KIND: u64 = 15;
const KEYWORD_KIND: u64 = super::completion_keywords::KEYWORD_KIND;
pub(crate) const DECL_KEY: &str = "ridxDecl";

/// Marks `item` as declared from the 1-based `line` of `file`: a function's parameters name the placeholders of its
/// call ([`apply`]), and `completionItem/resolve` reads the declaration's doc comment from there.
pub(crate) fn mark_decl(item: &mut Value, file: &Path, line: u32) {
    if let Some(file) = file.to_str() {
        item["data"] = json!({ DECL_KEY: { "file": file, "line": line } });
    }
}

/// Where `item` is declared, by its mark.
pub(crate) fn item_decl(item: &Value) -> Option<(String, u32)> {
    let decl = item.get("data")?.get(DECL_KEY)?;
    Some((decl["file"].as_str()?.to_string(), decl["line"].as_u64()? as u32))
}

/// The cursor's line split around the cursor, with what the edits need to know about it.
pub struct EditSite<'a> {
    /// The line up to the cursor.
    pub before: &'a str,
    /// The line from the cursor on.
    pub after: &'a str,
    pub line_0based: u32,
    /// The byte of the document the line starts at.
    pub line_start: usize,
    /// The cursor's UTF-16 column.
    pub col_utf16: u32,
    /// Whether the cursor is inside a `use` item, where a function is named, not called.
    pub in_use_item: bool,
    /// The whole document, for the imports a postfix snippet needs and the declarations it holds.
    pub doc_text: &'a str,
    /// The document's path.
    pub file: &'a Path,
}

impl EditSite<'_> {
    /// The LSP position of byte `at` of the document, on the cursor's line or above it.
    fn position(&self, at: usize) -> Value {
        let text = &self.doc_text[..at.max(self.line_start)];
        let lines_up = text[at..].matches('\n').count() as u32;
        let column = text[text[..at].rfind('\n').map_or(0, |end| end + 1)..at].encode_utf16().count();
        json!({ "line": self.line_0based - lines_up, "character": column })
    }
}

/// The parameters of the function declared at `decl`: from the open document when it is declared there.
fn decl_params(site: &EditSite<'_>, decl: &(String, u32), name: &str) -> Option<FnParams> {
    let file = Path::new(&decl.0);
    if file == site.file {
        params_in(site.doc_text, decl.1, name)
    } else {
        params_on_disk(file, decl.1, name)
    }
}

/// Gives every item of a completion response (`{items: [...]}` or a bare list) the edit accepting it makes.
pub fn apply(response: &mut Value, site: &EditSite<'_>) {
    let snippets = client().snippets;
    let items = match response {
        Value::Array(items) => items,
        Value::Object(obj) => match obj.get_mut("items") {
            Some(Value::Array(items)) => items,
            _ => return,
        },
        _ => return,
    };
    let word = word_at(site);
    super::completion_spelling::name_items(items, site.file, word.after_raw);
    let is_postfix = |it: &Value| it["kind"].as_u64() == Some(SNIPPET_KIND);
    let receiver = items.iter().any(is_postfix).then(|| receiver_of(site.doc_text, site.line_start + word.start)).flatten();
    // A `let … else` is a statement.
    let can_stand = |it: &Value| receiver.as_ref().is_some_and(|recv| recv.place == Place::Statement || written(it) != "lete");
    items.retain(|it| !is_postfix(it) || can_stand(it));
    let head = &site.before[..word.start];
    let method_call = head.ends_with('.') && !head.ends_with("..");
    for it in items.iter_mut() {
        let decl = item_decl(it);
        if it.get("textEdit").is_some() {
            continue;
        }
        match it["kind"].as_u64() {
            Some(METHOD_KIND | FUNCTION_KIND) if !site.in_use_item && !word.followed_by_call => {
                let name = written(it);
                // Under the name of a `use … as name` it is declared by another one.
                let name = it["data"][DECL_KEY]["name"].as_str().unwrap_or_else(|| name.rsplit('.').next().unwrap_or(name)).to_string();
                // A live signature supplies parameter names for dot calls.
                // Path calls still require a declaration to name placeholders.
                let params = it["detail"]
                    .as_str()
                    .filter(|s| method_call && s.contains("fn "))
                    .and_then(|s| params_in(s, 1, &name))
                    .or_else(|| decl.as_ref().and_then(|d| decl_params(site, d, &name)));
                call_edit(it, site, &word, method_call, params.as_ref());
            }
            Some(SNIPPET_KIND) => {
                if let Some(recv) = receiver.as_ref() {
                    postfix_edit(it, site, &word, recv, snippets);
                }
            }
            // A keyword's snippet replaces the word; without snippets the keyword alone.
            Some(KEYWORD_KIND) if it["insertText"].is_string() => {
                let snippet = it["insertText"].as_str().unwrap_or_default();
                let text = if snippets { snippet } else { super::completion_keywords::plain_text(it["label"].as_str().unwrap_or_default(), snippet) };
                let (text, is_snippet) = (text.to_string(), snippets && text.contains('$'));
                set_main_edit(it, site, &word, text, is_snippet);
            }
            _ => {}
        }
    }
    // The editor replaces the word it sees at the cursor, which may not have the `r#`.
    for it in items.iter_mut() {
        let text = written(it).to_string();
        if it.get("textEdit").is_none() && (word.raw || text.contains("r#")) {
            set_main_edit(it, site, &word, text, false);
        }
        if let Some(filter) = it["filterText"].as_str().filter(|_| word.after_raw) {
            it["filterText"] = json!(format!("r#{filter}"));
        }
    }
    super::completion_spelling::spell_edits(items, site.file);
    items.iter_mut().for_each(set_text_mode);
}

/// What `item` writes without an edit. For a client without label details its label may also hold a note.
fn written(item: &Value) -> &str {
    item["insertText"].as_str().or(item["label"].as_str()).unwrap_or_default()
}

/// The word under the cursor: its UTF-16 range on the line, with its `r#`, and whether a call already follows it.
pub(super) struct Word {
    /// The byte of the line it starts at.
    start: usize,
    start_utf16: u32,
    end_utf16: u32,
    /// It is written with `r#`, and that stands before the cursor.
    raw: bool,
    after_raw: bool,
    followed_by_call: bool,
}

pub(super) fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn word_at(site: &EditSite<'_>) -> Word {
    let (line, cursor) = (format!("{}{}", site.before, site.after), site.before.len());
    let word = raw_names::typed_at(&line, cursor);
    let (prefix, suffix, rest) = (&line[word.start..cursor], &line[cursor..word.end], line[word.end..].trim_start());
    let prefix_utf16: u32 = prefix.chars().map(|c| c.len_utf16() as u32).sum();
    let suffix_utf16: u32 = suffix.chars().map(|c| c.len_utf16() as u32).sum();
    Word {
        start: word.start,
        start_utf16: site.col_utf16.saturating_sub(prefix_utf16),
        end_utf16: site.col_utf16 + suffix_utf16,
        raw: line[word].starts_with("r#"),
        after_raw: prefix.starts_with("r#"),
        followed_by_call: rest.starts_with('(') || rest.starts_with('!') || rest.starts_with("::<"),
    }
}

fn range(line: u32, start: u32, end: u32) -> Value {
    json!({ "start": { "line": line, "character": start }, "end": { "line": line, "character": end } })
}

pub(super) fn set_main_edit(it: &mut Value, site: &EditSite<'_>, word: &Word, text: String, snippets: bool) {
    if let Some(obj) = it.as_object_mut() {
        obj.remove("insertText");
    }
    it["textEdit"] = json!({ "range": range(site.line_0based, word.start_utf16, word.end_utf16), "newText": text });
    if snippets {
        it["insertTextFormat"] = json!(2);
    }
    if it.get("filterText").is_none() {
        let label = it["label"].clone();
        it["filterText"] = label;
    }
}

/// Writes what the snippet makes of its receiver in the place of both.
fn postfix_edit(it: &mut Value, site: &EditSite<'_>, word: &Word, recv: &Receiver, snippets: bool) {
    let name = written(it).to_string();
    let Some(template) = postfix_template(&name, it["detail"].as_str().unwrap_or_default(), recv.place) else { return };
    // These go between the operators before the receiver and it.
    let start = if matches!(name.as_str(), "ref" | "refm" | "deref" | "not" | "drop") { recv.range.start } else { recv.from };
    let mut receiver = site.doc_text[start..recv.range.end].to_string();
    // `match S {} {}` and `let Some(_) = S {} else {}` are no Rust.
    let is_before_block = matches!(name.as_str(), "match" | "if" | "ifl" | "while" | "for");
    if (is_before_block && recv.is_literal) || (name == "lete" && receiver.ends_with('}')) {
        receiver = format!("({receiver})");
    }
    let indent = format!("\n{}", indent_at(site.doc_text, if recv.has_comment { recv.dot } else { start }));
    let text = if snippets {
        // The editor gives each new line the indentation of the one before the snippet.
        let escaped = receiver.replace(&indent, "\n").replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}");
        template.replace("{R}", &escaped)
    } else {
        strip_placeholders(&template).replace('\n', &indent).replace("{R}", &receiver)
    };
    let word_start = site.line_start + word.start;
    // A comment between them stays where it is.
    let comment = recv.dot - site.doc_text[recv.range.end..recv.dot].trim_start().len();
    let removed = if recv.has_comment { vec![(start, comment), (recv.dot, word_start)] } else { vec![(start, word_start)] };
    let remove = |(from, to)| json!({ "range": { "start": site.position(from), "end": site.position(to) }, "newText": "" });
    let mut extra: Vec<Value> = removed.into_iter().map(remove).collect();
    let import = match name.as_str() {
        "arc" => Some("std::sync::Arc"),
        "rc" => Some("std::rc::Rc"),
        _ => None,
    };
    if let Some(edit) = import.and_then(|path| super::auto_import::compute_auto_import_edit(site.doc_text, path)) {
        extra.push(edit);
    }
    set_main_edit(it, site, word, text, snippets);
    it["additionalTextEdits"] = Value::Array(extra);
}

/// rust-analyzer's text for the postfix snippet `name` (its `detail` tells `Some` from `Ok`), `{R}` standing for the
/// receiver, which stands at `place`.
fn postfix_template(name: &str, detail: &str, place: Place) -> Option<String> {
    let variant = if detail.contains("Ok") { "Ok" } else { "Some" };
    let of_variant = detail.starts_with("let Some") || detail.starts_with("let Ok");
    let block = |head: String| format!("{head} {{\n    $0\n}}");
    Some(match name {
        "arc" => "Arc::new({R})".into(),
        "box" => "Box::new({R})".into(),
        "call" => "${1}({R})".into(),
        "const" => "const { {R} }".into(),
        "dbg" => "dbg!({R})".into(),
        "dbgr" => "dbg!(&{R})".into(),
        "deref" => "*{R}".into(),
        "err" => "Err({R})".into(),
        "ok" => "Ok({R})".into(),
        "pinbox" => "Box::pin({R})".into(),
        "rc" => "Rc::new({R})".into(),
        "ref" => "&{R}".into(),
        "refm" => "&mut {R}".into(),
        "return" => "return {R}".into(),
        "some" => "Some({R})".into(),
        "unsafe" => "unsafe { {R} }".into(),
        "not" => "!{R}".into(),
        "break" => "break {R}".into(),
        "drop" => "drop({R})".into(),
        "let" if of_variant => format!("let {variant}(${{1:_}}) = {{R}}"),
        "letm" if of_variant => format!("let {variant}(mut $1) = {{R}}"),
        "let" | "letm" => {
            let binding = if name == "let" { "let $1 = {R}" } else { "let mut $1 = {R}" };
            match place {
                Place::Condition => binding.into(),
                Place::Body => format!("{{\n    {binding};\n    $0\n}}"),
                _ => format!("{binding};$0"),
            }
        }
        "match" => "match {R} {\n    ${1:_} => {$0}\n}".into(),
        "if" => block("if {R}".into()),
        "ifl" => block(format!("if let {variant}(${{1:_}}) = {{R}}")),
        "while" if detail.starts_with("while let") => block(format!("while let {variant}(${{1:_}}) = {{R}}")),
        "while" => block("while {R}".into()),
        "lete" => block(format!("let {variant}(${{1:_}}) = {{R}} else")) + ";",
        "for" => block("for ${1:ele} in {R}".into()),
        _ => return None,
    })
}

/// Snippet text as plain text: `${1:_}` becomes `_`, tab stops vanish.
fn strip_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'{') {
            chars.next();
            while chars.peek().is_some_and(char::is_ascii_digit) {
                chars.next();
            }
            if chars.peek() == Some(&':') {
                chars.next();
            }
            for d in chars.by_ref() {
                if d == '}' {
                    break;
                }
                out.push(d);
            }
        } else {
            while chars.peek().is_some_and(char::is_ascii_digit) {
                chars.next();
            }
        }
    }
    out
}

/// Whether `offset` of a text without its comments (see [`mask_comments_and_strings`]) lies inside a `use` item: between
/// it and the keyword before it stands only what a use tree can hold (`use a::{b::{c}, d`).
///
/// [`mask_comments_and_strings`]: crate::lsp::editing::action_parse::mask_comments_and_strings
pub fn in_use_item(masked: &str, offset: usize) -> bool {
    let of_a_tree = |c: char| c.is_alphanumeric() || c.is_whitespace() || matches!(c, '_' | '#' | ':' | ',' | '*' | '{' | '}');
    for line in masked[..offset.min(masked.len())].rsplit('\n') {
        let tree = line.rsplit(|c| !of_a_tree(c)).next().unwrap_or("");
        let keyword = tree
            .rmatch_indices("use")
            .map(|(at, _)| (&tree[..at], &tree[at + 3..]))
            .find(|(before, after)| (after.is_empty() || after.starts_with(char::is_whitespace)) && !before.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '#'));
        if let Some((before, _)) = keyword {
            let before = before.trim_end();
            return before.is_empty() || before.ends_with(['{', '}']) || before.ends_with("pub");
        }
        if tree.len() < line.len() {
            return false;
        }
    }
    false
}

#[cfg(test)]
#[path = "tests/completion_edits_tests.rs"]
pub(crate) mod tests;
