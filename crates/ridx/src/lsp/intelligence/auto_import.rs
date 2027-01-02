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

use super::use_place::UsePlace;
use serde_json::Value;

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

/// Whether `name` stands for an item of the prelude or a primitive type where nothing else is declared under it.
pub fn is_prelude_name(name: &str) -> bool {
    PRIMITIVE_TYPES.contains(&name) || RUST_PRELUDE_PATHS.iter().any(|path| path.rsplit("::").next() == Some(name))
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

    Some(UsePlace::at(doc_text, 0)?.edit(symbol_path))
}

/// The 0-based line at which a new import of the file starts.
pub fn find_use_insert_line(doc_text: &str) -> u32 {
    UsePlace::at(doc_text, 0).map_or(0, |place| place.line)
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
