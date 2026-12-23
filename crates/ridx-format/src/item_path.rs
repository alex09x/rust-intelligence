/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The path of an item of a crate, complete and from its root.
//!
//! A shard writes the items of its own crate from the root (`de::Visitor`) and those of other crates with the name of
//! the crate in front (`serde::de::Visitor`). An item at the root can have the name of a crate, like the module `config`
//! of the crate `config`. It and everything in it are written in full in the own shard too (`config::config::load`). So a
//! path of an own item that starts with the name of its crate is complete. How a shard writes an item, only the shard
//! can tell: `IndexReader::recorded`, `from_root` and `complete`.

use std::borrow::Cow;

/// Whether `path` starts with the name of the crate `krate` or is that name.
pub fn is_full(path: &str, krate: &str) -> bool {
    path.strip_prefix(krate).is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// The item of `krate` at `path` (complete, or as the crate's shard writes it), as other crates write it. A path that
/// starts with a type (`<Stats as Clone>::clone`) stays as it is.
pub fn full<'a>(path: &'a str, krate: &str) -> Cow<'a, str> {
    if krate.is_empty() || path.starts_with('<') || is_full(path, krate) {
        Cow::Borrowed(path)
    } else if path.is_empty() {
        Cow::Owned(krate.to_string())
    } else {
        Cow::Owned(format!("{krate}::{path}"))
    }
}

/// What source text has after `crate::` for the item of `krate` at `path` (complete, or as the crate's shard writes it):
/// nothing for the root.
pub fn to_root<'a>(path: &'a str, krate: &str) -> &'a str {
    if path == krate {
        return "";
    }
    path.strip_prefix(krate).and_then(|rest| rest.strip_prefix("::")).unwrap_or(path)
}

/// `text`, a type or a signature, with every path cut to its last name: `std::vec::Vec<shapes::r#type::Made>` is
/// `Vec<Made>`. What follows a qualified type stays (`<Self as Serializer>::Ok`), and so does a string (`Of<"a::b">`).
pub fn short(text: &str) -> String {
    let in_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let (mut name, mut rest) = (0, text);
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("::").filter(|after| out.len() > name && after.starts_with(|c: char| c.is_alphabetic() || c == '_')) {
            out.truncate(name);
            rest = after;
            continue;
        }
        let end = if c == '"' && !out.ends_with('\'') { string_end(rest) } else { c.len_utf8() };
        out.push_str(&rest[..end]);
        // `r#type` is one name.
        if !in_name(c) && &out[name..] != "r#" {
            name = out.len();
        }
        rest = &rest[end..];
    }
    out
}

/// Where the string literal ends that `text` starts with.
fn string_end(text: &str) -> usize {
    let mut escaped = false;
    let quote = text.char_indices().skip(1).find(|&(_, c)| {
        let ends = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        ends
    });
    quote.map_or(text.len(), |(at, _)| at + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_is_shown_with_the_last_names_of_its_paths() {
        for (text, shown) in [
            ("std::vec::Vec<std::string::String>", "Vec<String>"),
            ("std::option::Option<&'a std::string::String>", "Option<&'a String>"),
            ("(u8, crate::a::B)", "(u8, B)"),
            ("Vec<shapes::r#type::Kind, shapes::r#box>", "Vec<Kind, r#box>"),
            ("<Self as ser::Serializer>::Ok", "<Self as Serializer>::Ok"),
            ("std::vec::Vec::<u8>::new", "Vec::<u8>::new"),
            ("a::Of<{ r#\"b\"# }>", "Of<{ r#\"b\"# }>"),
            ("a::Of<\"b::c \\\" d::e\", '\"', b::C>", "Of<\"b::c \\\" d::e\", '\"', C>"),
        ] {
            assert_eq!(short(text), shown);
        }
    }

    #[test]
    fn an_item_named_like_its_crate_is_written_in_full_everywhere() {
        for (shard, others, text) in [
            ("load", "config::load", "load"),
            ("nested::load", "config::nested::load", "nested::load"),
            ("configure::load", "config::configure::load", "configure::load"),
            ("config::config", "config::config", "config"),
            ("config::config::load", "config::config::load", "config::load"),
        ] {
            for path in [shard, others] {
                assert_eq!(full(path, "config"), others);
                assert_eq!(to_root(path, "config"), text);
            }
        }
    }

    #[test]
    fn the_root_and_paths_of_types() {
        assert_eq!((full("", "config").as_ref(), to_root("config", "config")), ("config", ""));
        assert_eq!(full("<config::config::Config as core::clone::Clone>::clone", "config"), "<config::config::Config as core::clone::Clone>::clone");
        assert!(is_full("config", "config") && is_full("config::load", "config") && !is_full("configure::load", "config"));
    }
}
