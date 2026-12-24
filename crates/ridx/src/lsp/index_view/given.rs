/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The rename of a name in new text that a `use … as` gives. What it stands for leads to the item, and the question is about the name.

use super::places::character_of;
use super::typed::{place_of, Texts};
use super::uses::is_keyword;
use super::{about, byte_at, kept, of_index, Asked, Files, Place, World};
use crate::lsp::editing::alias_names::{Parsed, Text};
use crate::lsp::protocol::path_to_uri;
use ridx_format::{raw_names, Written};
use serde_json::Value;
use std::path::Path;

/// The name of the item in front of `as`, when the one at `at` of `text` stands behind it.
pub(super) fn item_before(text: &str, at: Place) -> Option<Place> {
    let text = Text { file: String::new(), text: text.to_string() };
    let word = raw_names::token_at(&text.text, byte_at(&text.text, at))?;
    let parsed = Parsed::new(&text);
    let import = parsed.imports.iter().find(|import| import.leaf.alias.as_ref() == Some(&word))?;
    Some(place_in(&text.text, import.leaf.path.last()?.start))
}

fn place_in(text: &str, byte: usize) -> Place {
    let start = text[..byte].rfind('\n').map_or(0, |end| end + 1);
    (text[..byte].matches('\n').count() as u32, character_of(&text[start..], byte - start))
}

/// Where the name asked about, in new text, is one that a `use … as` gives.
pub(super) enum Given {
    /// In the text that was indexed too: the question about a place of it there.
    Indexed(Value),
    /// The `use` is new, and only the text has the name.
    New,
}

/// `None` when the name asked about is no such one, or its place has an indexed text.
pub(super) fn given(msg: &Value, asked: &Asked, files: &Files, world: &World<'_>) -> Option<Given> {
    let (at, moved) = (asked.at?, files.get(&asked.file)?);
    if kept(asked, at, moved, world.ov).is_some() {
        return None;
    }
    let text = Text { file: asked.file.clone(), text: moved.now.clone() };
    let (byte, parsed) = (byte_at(&text.text, at), Parsed::new(&text));
    let word = raw_names::token_at(&text.text, byte)?;
    let name = text.plain(&word);
    if parsed.imports.iter().any(|import| import.leaf.alias.as_ref() == Some(&word)) {
        return Some(Given::New);
    }
    let ws = world.mr.find_workspace_for_path(Path::new(&asked.file))?;
    let item = Texts { ws, now: world.ov, files }.target_at(&asked.file, &text.text, byte)?.ok()?;
    if is_keyword(name) || raw_names::is_token_of(name, item.name.rsplit("::").next().unwrap_or(item.name)) {
        return None;
    }
    if parsed.path_before(word.start).is_empty() {
        let import = parsed.closest_imports(name, word.start).into_iter().next()?.name()?.start;
        return Some(moved.name_before(place_in(&text.text, import)).map_or(Given::New, |(before, _)| Given::Indexed(about(msg, &asked.uri, before))));
    }
    // Behind the path of a module: any other place that has the item by this name.
    let mut conv = of_index(files);
    let (file, (line, character)) = place_of(&item, &mut conv);
    let col = conv.utf16_col_to_char_col(&file, line + 1, character);
    let mut others = ws.references_of_name_at(&file, line + 1, col).into_iter().filter(|r| r.written == Written::OtherName);
    let other = others.find_map(|r| {
        let file = r.resolved_path().to_str()?.to_string();
        let (line, col) = (r.span.start_line(), r.span.start_col());
        let text = Text { text: conv.text_of(&file)?, file };
        let is_it = raw_names::token_at(&text.text, text.byte_at(line, col)?).is_some_and(|word| text.plain(&word) == name);
        let place: Place = (line - 1, conv.char_col_to_utf16_col(&text.file, line, col));
        is_it.then(|| Given::Indexed(about(msg, &path_to_uri(&text.file), place)))
    });
    // The item itself is not asked about.
    Some(other.unwrap_or(Given::New))
}
