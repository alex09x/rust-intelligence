/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! How workspace symbol search matches a query against a name: substring, subsequence, and rust-analyzer's
//! smart-case subsequence.

use super::path_text::path_matches;

/// How a search for symbols finds an item: by its whole name, or by a part of that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SymbolMatch {
    Exact,
    Part,
}

/// Whether [`search_workspace_symbols`](crate::WorkspaceIndex::search_workspace_symbols) would find the item at `path` of the crate `krate`, for
/// one that the index does not have.
pub fn symbol_match(query: &str, krate: &str, path: &str) -> Option<SymbolMatch> {
    let (query, path) = (&*crate::raw_names::shown(query), &*crate::raw_names::shown(path));
    let [name, last] = [path, query].map(|path| path.rsplit("::").next().unwrap_or(path));
    let is_found = if query.contains("::") {
        path_matches(krate, path, query)
    } else {
        !query.is_empty() && (query.starts_with("__") || !name.starts_with("__")) && ra_fuzzy_match(name, query, query.chars().any(char::is_uppercase))
    };
    is_found.then_some(if name == last { SymbolMatch::Exact } else { SymbolMatch::Part })
}

pub(super) fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.len() < needle_lower.len() {
        return false;
    }
    let first = needle_lower[0];
    let first_upper = first.to_ascii_uppercase();
    let max_start = haystack.len() - needle_lower.len();
    for i in 0..=max_start {
        let b = haystack[i];
        if (b == first || b == first_upper) && haystack[i + 1..i + needle_lower.len()].eq_ignore_ascii_case(&needle_lower[1..]) {
            return true;
        }
    }
    false
}

pub(super) fn is_fuzzy_subseq(name: &str, query: &str) -> bool {
    if !(2..=12).contains(&query.len()) || name.len() < query.len() || !name.is_ascii() || !query.is_ascii() {
        return false;
    }
    let has_upper = query.bytes().any(|b| b.is_ascii_uppercase());
    let mut nb = name.bytes();
    for qb in query.bytes() {
        let found = if has_upper && qb.is_ascii_uppercase() { nb.any(|c| c == qb) } else { nb.any(|c| c.eq_ignore_ascii_case(&qb)) };
        if !found {
            return false;
        }
    }
    true
}

/// rust-analyzer's symbol match: the query is a subsequence of the name, compared case-insensitively except for the
/// query's own uppercase letters when it has any.
pub(super) fn ra_fuzzy_match(name: &str, query: &str, case_sensitive: bool) -> bool {
    if name.len() < query.len() {
        return false;
    }
    // Smart case: with an uppercase letter in the query its uppercase letters must match exactly; lowercase ones
    // always match either case (`oolVisito` finds `TagContentOtherFieldVisitor`, `Option` misses `option`).
    if name.is_ascii() && query.is_ascii() {
        let mut nb = name.bytes();
        return query.bytes().all(|q| nb.any(|n| if case_sensitive && q.is_ascii_uppercase() { n == q } else { n.eq_ignore_ascii_case(&q) }));
    }
    let mut name_chars = name.chars();
    query.chars().all(|q| name_chars.any(|n| if case_sensitive && q.is_uppercase() { n == q } else { n.to_lowercase().eq(q.to_lowercase()) }))
}

#[cfg(test)]
mod tests {
    use super::{symbol_match, SymbolMatch::*};

    #[test]
    fn an_item_is_found_by_its_name_a_part_of_it_or_its_path() {
        for (query, path, expected) in [
            ("work", "tasks::Task::work", Some(Exact)),
            ("r#type", "shapes::r#type", Some(Exact)),
            ("wk", "tasks::Task::work", Some(Part)),
            ("Work", "tasks::Task::work", None),
            ("tasks", "tasks::Task::work", None),
            ("hidden", "__hidden", None),
            ("", "tasks", None),
            ("Task::work", "tasks::Task::work", Some(Exact)),
            ("one::tasks::Task", "tasks::Task", Some(Exact)),
            ("tasks::Ta", "tasks::Task", Some(Part)),
            ("other::Task", "tasks::Task", None),
        ] {
            assert_eq!(symbol_match(query, "one", path), expected, "{query}");
        }
    }
}
