/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The text of a recorded path: its segments, its generic lists, and whether a path query is in it.

use super::workspace_symbol_match::contains_ascii_ci;
use std::borrow::Cow;

/// `path` split at its `::`s outside angle brackets: `<Foo as a::Bar>::f` is two segments. The `>` of a `->` inside
/// one (`Handler::<fn() -> a::B>::call`) closes nothing (review of #14).
pub fn path_segments(path: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0usize, 0usize);
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => depth += 1,
            b'>' if depth > 0 && (i == 0 || bytes[i - 1] != b'-') => depth -= 1,
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => {
                out.push(&path[start..i]);
                start = i + 2;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&path[start..]);
    out
}

/// The type of a qualified-self segment, `a::Foo<T>` of `<a::Foo<T> as Debug>`; `None` for a generic list only (`<T>`).
pub fn qualified_self_type(segment: &str) -> Option<&str> {
    let inner = segment.strip_prefix('<')?.strip_suffix('>')?;
    // ` as ` outside the type's own brackets.
    let mut depth = 0usize;
    let bytes = inner.as_bytes();
    for i in 0..bytes.len() {
        match bytes[i] {
            b'<' => depth += 1,
            b'>' if depth > 0 && (i == 0 || bytes[i - 1] != b'-') => depth -= 1,
            b' ' if depth == 0 && inner[i..].starts_with(" as ") => return Some(&inner[..i]),
            _ => {}
        }
    }
    None
}

/// `path` without the generic lists of its segments: `mpsc::Receiver::<T>::recv_many` is `mpsc::Receiver::recv_many`,
/// `<a::Foo<T> as Debug>::fmt` is `a::Foo::fmt`.
pub fn path_without_generics(path: &str) -> Cow<'_, str> {
    if !path.contains('<') {
        return Cow::Borrowed(path);
    }
    let mut parts: Vec<String> = Vec::new();
    for seg in path_segments(path) {
        let seg = seg.trim();
        if seg.starts_with('<') {
            if let Some(ty) = qualified_self_type(seg) {
                parts.push(path_without_generics(ty).into_owned());
            }
            continue;
        }
        parts.push(seg.split('<').next().unwrap_or(seg).to_string());
    }
    Cow::Owned(parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("::"))
}

/// Whether a path query is in `path`, both read as written and without generic lists, with or without the crate's name
/// in front (`rapidfire::mpsc::Receiver::<T>::recv_many`, `Receiver::recv_many`). The query has no `r#`.
pub(super) fn path_matches(crate_name: &str, path: &str, query: &str) -> bool {
    let path = &*crate::raw_names::shown(path);
    // Every form below holds the query's last segment's name as written: skip the rest without building them.
    // Taken from the query without its generic lists: `Map::get::<K, a::Key>` ends in `get`, not `Key>` (review of #14).
    let q_plain = path_without_generics(query);
    let last = q_plain.rsplit("::").next().unwrap_or(&q_plain).to_ascii_lowercase();
    if !last.is_empty() && !contains_ascii_ci(path.as_bytes(), last.as_bytes()) {
        return false;
    }
    let plain = path_without_generics(path);
    let with_crate = |p: &str| if crate::item_path::is_full(p, crate_name) { p.to_string() } else { format!("{crate_name}::{p}") };
    let candidates = [path.to_string(), plain.to_string(), with_crate(path), with_crate(&plain)];
    let queries = [query.to_ascii_lowercase(), q_plain.to_ascii_lowercase()];
    candidates.iter().any(|c| queries.iter().any(|q| contains_ascii_ci(c.as_bytes(), q.as_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_reads_without_the_generic_lists_of_its_segments() {
        assert_eq!(path_without_generics("mpsc::Receiver::<T>::recv_many"), "mpsc::Receiver::recv_many");
        assert_eq!(path_without_generics("queue::Queue::<T, N>::claim_bounded"), "queue::Queue::claim_bounded");
        assert_eq!(path_without_generics("a::Map<K, Vec<V>>::get"), "a::Map::get");
        assert_eq!(path_without_generics("plain::path"), "plain::path");
        // The type of a qualified self stays (review of #14).
        assert_eq!(path_without_generics("<a::Foo<T> as core::fmt::Debug>::fmt"), "a::Foo::fmt");
        assert_eq!(path_without_generics("m::Handler::<fn() -> a::B>::call"), "m::Handler::call");
        assert_eq!(path_segments("m::Handler::<fn() -> a::B>::call"), ["m", "Handler", "<fn() -> a::B>", "call"]);
    }
}
