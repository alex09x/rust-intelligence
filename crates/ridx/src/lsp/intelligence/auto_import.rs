/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Auto-import intelligence: computes `use` insertion edits for external and workspace symbols.

use serde_json::{json, Value};

/// Standard Rust prelude full paths and primitive types that do not require explicit `use`.
const RUST_PRELUDE_PATHS: &[&str] = &[
    "core::option::Option",
    "std::option::Option",
    "core::result::Result",
    "std::result::Result",
    "core::result::Result::Ok",
    "core::result::Result::Err",
    "alloc::string::String",
    "std::string::String",
    "alloc::vec::Vec",
    "std::vec::Vec",
    "alloc::boxed::Box",
    "std::boxed::Box",
    "core::clone::Clone",
    "core::marker::Copy",
    "core::marker::Send",
    "core::marker::Sync",
    "core::marker::Sized",
    "core::default::Default",
    "core::convert::Into",
    "core::convert::From",
    "core::convert::TryInto",
    "core::convert::TryFrom",
    "core::convert::AsRef",
    "core::convert::AsMut",
    "core::iter::Iterator",
    "core::iter::IntoIterator",
    "core::iter::FromIterator",
    "core::cmp::PartialEq",
    "core::cmp::PartialOrd",
    "core::cmp::Eq",
    "core::cmp::Ord",
    "core::ops::Drop",
];

const PRIMITIVE_TYPES: &[&str] = &["bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32", "f64"];

pub fn is_prelude_symbol(symbol_path: &str) -> bool {
    let symbol_path = symbol_path.trim_start_matches("::");
    if !symbol_path.contains("::") {
        return PRIMITIVE_TYPES.contains(&symbol_path);
    }
    if symbol_path.starts_with("core::prelude::") || symbol_path.starts_with("std::prelude::") {
        return true;
    }
    RUST_PRELUDE_PATHS.contains(&symbol_path)
}

pub fn compute_auto_import_edit(doc_text: &str, symbol_path: &str) -> Option<Value> {
    if !symbol_path.contains("::") {
        return None;
    }

    if is_prelude_symbol(symbol_path) {
        return None;
    }

    let symbol_name = symbol_path.rsplit("::").next().unwrap_or(symbol_path);

    // Check if the symbol or path is already imported
    if is_already_imported(doc_text, symbol_path, symbol_name) {
        return None;
    }

    insert_use_edit(doc_text, symbol_path)
}

/// The edit inserting `use {symbol_path};` among the imports of the module level at `cursor`: the file's, or those of
/// the inline module around it (`mod tests { … }`), after its last `use` or first in its body, at its indentation. For a
/// caller that knows the name not to be in scope there.
pub fn insert_use_edit_at(doc_text: &str, cursor: usize, symbol_path: &str) -> Option<Value> {
    let level = super::use_tree::level_at(doc_text, cursor);
    if level.0 == 0 {
        return insert_use_edit(doc_text, symbol_path);
    }
    let after = super::use_tree::level_uses(doc_text, level).last().map_or(level.0, |&(end, _)| end);
    // `mod a { fn f() {} }`: the next line is not in the module.
    if !doc_text[after..level.1].contains('\n') {
        return None;
    }
    let line = doc_text[..after].matches('\n').count() as u32 + 1;
    let body = &doc_text[level.0..level.1];
    let indent = body.lines().skip(1).find(|l| !l.trim().is_empty()).map_or("    ".to_string(), |l| l[..l.len() - l.trim_start().len()].to_string());
    Some(json!({
        "range": { "start": { "line": line, "character": 0 }, "end": { "line": line, "character": 0 } },
        "newText": format!("{indent}use {symbol_path};\n")
    }))
}

/// The edit inserting `use {symbol_path};` among the file's imports, for a caller that already knows the file's own
/// level does not import it (a `use` of `mod tests` does not count).
fn insert_use_edit(doc_text: &str, symbol_path: &str) -> Option<Value> {
    let insert_line = find_use_insert_line(doc_text);
    let new_text = format!("use {symbol_path};\n");

    Some(json!({
        "range": {
            "start": { "line": insert_line, "character": 0 },
            "end": { "line": insert_line, "character": 0 }
        },
        "newText": new_text
    }))
}

pub fn is_already_imported(doc_text: &str, symbol_path: &str, symbol_name: &str) -> bool {
    for stmt in extract_use_statements(doc_text) {
        if match_use_tree("", &stmt, symbol_path, symbol_name) {
            return true;
        }
    }
    false
}

fn match_use_tree(prefix: &str, tree: &str, target_path: &str, target_name: &str) -> bool {
    let mut depth = 0usize;
    let mut start = 0;
    let chars: Vec<char> = tree.chars().collect();
    let mut items = Vec::new();

    for (i, &c) in chars.iter().enumerate() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let slice: String = chars[start..i].iter().collect();
                let trimmed = slice.trim();
                if !trimmed.is_empty() {
                    items.push(trimmed.to_string());
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < chars.len() {
        let slice: String = chars[start..].iter().collect();
        let trimmed = slice.trim();
        if !trimmed.is_empty() {
            items.push(trimmed.to_string());
        }
    }

    for item in items {
        if check_use_item(prefix, &item, target_path, target_name) {
            return true;
        }
    }
    false
}

fn check_use_item(prefix: &str, item: &str, target_path: &str, target_name: &str) -> bool {
    let trimmed = item.trim();
    if trimmed.is_empty() {
        return false;
    }

    // Check if this item has a group: e.g. "collections::{HashMap, HashSet}" or "{HashMap}"
    if let Some(open) = trimmed.find('{') {
        if let Some(close) = trimmed.rfind('}') {
            if open < close {
                let head = trimmed[..open].trim_end_matches(':').trim();
                let new_prefix = if head.is_empty() {
                    prefix.to_string()
                } else if prefix.is_empty() {
                    head.to_string()
                } else {
                    format!("{prefix}::{head}")
                };
                let inner = &trimmed[open + 1..close];
                return match_use_tree(&new_prefix, inner, target_path, target_name);
            }
        }
    }

    // Leaf item
    let full = if prefix.is_empty() {
        trimmed.to_string()
    } else if trimmed == "*" {
        format!("{prefix}::*")
    } else {
        format!("{prefix}::{trimmed}")
    };

    if full == target_path {
        return true;
    }

    // Glob import with strict segment boundary check (prevents foo::bar matching foo::bar_ext::*)
    if let Some(glob_parent) = full.strip_suffix("::*") {
        let parent_boundary = format!("{glob_parent}::");
        if target_path.starts_with(&parent_boundary) {
            return true;
        }
    }

    // Top-level or nested alias
    if let Some((orig, alias)) = full.split_once(" as ") {
        if orig.trim() == target_path || alias.trim() == target_name {
            return true;
        }
    }

    let leaf_name = full.rsplit("::").next().unwrap_or(&full);
    leaf_name == target_name && (full == target_path || full == target_name)
}

fn extract_use_statements(doc_text: &str) -> Vec<String> {
    let mut stmts = Vec::new();
    let mut current_stmt = String::new();
    let mut in_use = false;

    for line in doc_text.lines() {
        let trimmed = line.trim();
        if !in_use {
            if trimmed.starts_with("use ") || trimmed.starts_with("pub use ") {
                let start_idx = if let Some(idx) = trimmed.find("use ") { idx + 4 } else { 0 };
                current_stmt.push_str(&trimmed[start_idx..]);
                if trimmed.ends_with(';') {
                    let cleaned = current_stmt.trim_end_matches(';').trim().to_string();
                    stmts.push(cleaned);
                    current_stmt.clear();
                } else {
                    in_use = true;
                    current_stmt.push(' ');
                }
            }
        } else {
            current_stmt.push_str(trimmed);
            if trimmed.ends_with(';') {
                let cleaned = current_stmt.trim_end_matches(';').trim().to_string();
                stmts.push(cleaned);
                current_stmt.clear();
                in_use = false;
            } else {
                current_stmt.push(' ');
            }
        }
    }
    stmts
}

pub fn find_use_insert_line(doc_text: &str) -> u32 {
    let lines: Vec<&str> = doc_text.lines().collect();
    let mut last_use_line: Option<usize> = None;
    let mut header_end_line = 0usize;
    let mut in_multiline_use = false;
    let mut brace_depth = 0i32;
    // Inside `/* … */`: whether it is `/*! … */`, the docs of the file.
    let mut comment = None::<bool>;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();

        // A comment is of the header when a blank line or the docs of the file follow it (a license), else of the item
        // below it.
        if comment.is_some() || !in_multiline_use && trimmed.starts_with("/*") {
            let is_docs = comment.unwrap_or(trimmed.starts_with("/*!"));
            comment = (!trimmed.contains("*/")).then_some(is_docs);
            if comment.is_none() && is_docs && last_use_line.is_none() {
                header_end_line = idx + 1;
            }
            continue;
        }
        if !in_multiline_use && trimmed.starts_with("//") && !trimmed.starts_with("//!") {
            continue;
        }

        if in_multiline_use {
            last_use_line = Some(idx);
            for ch in trimmed.chars() {
                if ch == '{' {
                    brace_depth += 1;
                } else if ch == '}' {
                    brace_depth -= 1;
                }
            }
            if brace_depth <= 0 && trimmed.contains(';') {
                in_multiline_use = false;
                brace_depth = 0;
            }
            continue;
        }

        // Track header comments / inner attributes, the `#!/…` of a script too
        if trimmed.starts_with("//!") || trimmed.starts_with("#!") || trimmed.is_empty() {
            if last_use_line.is_none() {
                header_end_line = idx + 1;
            }
            continue;
        }

        if trimmed.starts_with("use ") || trimmed.starts_with("pub use ") {
            last_use_line = Some(idx);
            for ch in trimmed.chars() {
                if ch == '{' {
                    brace_depth += 1;
                } else if ch == '}' {
                    brace_depth -= 1;
                }
            }
            if brace_depth > 0 || !trimmed.ends_with(';') {
                in_multiline_use = true;
            }
            continue;
        }

        // The first code that is neither header nor `use` ends the file's import block: a `use` further down belongs
        // to an item (`mod tests { use … }`), not to the file.
        break;
    }

    if let Some(last_use) = last_use_line {
        (last_use + 1) as u32
    } else {
        header_end_line as u32
    }
}

#[cfg(test)]
mod tests {
    use super::find_use_insert_line;

    #[test]
    fn an_import_goes_below_the_license_and_the_docs_of_a_file() {
        let license = "/*\n * A license\n\n * of four lines */\n";
        for (text, line) in [
            (format!("{license}\nfn main() {{}}\n"), 5),
            (format!("// typed on top\n{license}\nuse std::fmt;\n// and\nuse std::io;\n\nfn main() {{}}\n"), 9),
            // An import above these docs would not compile.
            (format!("{license}\n//! Docs.\nfn main() {{}}\n"), 6),
            (format!("{license}/*! Docs\n of the file */\nfn main() {{}}\n"), 6),
            ("#!/usr/bin/env run\n#![allow(unused)]\nfn main() {}\n".to_string(), 2),
            // The comment of the first item stays with it.
            ("// Starts.\nfn main() {}\n".to_string(), 0),
            ("use std::fmt;\n/* The start. */\nfn main() {}\n".to_string(), 1),
        ] {
            assert_eq!(find_use_insert_line(&text), line, "{text}");
        }
    }
}
