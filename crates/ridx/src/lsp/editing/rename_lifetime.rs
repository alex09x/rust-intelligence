/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The rename of a lifetime, or of the label of a loop.

use super::alias_again::range_of;
use super::ident::is_valid_rust_ident;
use crate::lsp::error::{LspError, LspResult};
use crate::lsp::navigation::generic_params::{lifetime_at, places};
use serde_json::{json, Value};
use std::ops::Range;

/// The place that is asked about, and all places of the name there.
type Found = (Range<usize>, Vec<Range<usize>>);

/// The lifetime or the label at byte `at` of `text`. None where another name or nothing stands.
fn found(text: &str, at: usize) -> Option<LspResult<Found>> {
    let asked = lifetime_at(text, at)?;
    let name = &text[asked.clone()];
    if matches!(name, "'static" | "'_") {
        return Some(Err(LspError::request_failed(format!("Cannot rename reserved lifetime '{name}'"))));
    }
    let not_declared = || LspError::request_failed(format!("Cannot rename `{name}`: nothing around it declares it"));
    Some(places(text, asked.start).map(|places| (asked, places.all)).ok_or_else(not_declared))
}

/// What `prepareRename` answers there.
pub(super) fn prepare(text: &str, at: usize) -> Option<LspResult<Value>> {
    Some(found(text, at)?.map(|(asked, _)| json!({ "range": range_of(text, &asked), "placeholder": &text[asked] })))
}

/// The edits that give it the name `new_name`, which can be written with its quote or without.
pub(super) fn edits(text: &str, at: usize, new_name: &str) -> Option<LspResult<Vec<Value>>> {
    let places = match found(text, at)? {
        Ok((_, places)) => places,
        Err(error) => return Some(Err(error)),
    };
    let name = new_name.strip_prefix('\'').unwrap_or(new_name);
    if !is_valid_rust_ident(name) || matches!(name, "static" | "_") {
        return Some(Err(LspError::request_failed(format!("Invalid lifetime name '{new_name}'"))));
    }
    Some(Ok(places.iter().map(|place| json!({ "range": range_of(text, place), "newText": format!("'{name}") })).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lifetime_is_renamed_from_each_of_its_places() {
        let text = "impl<'a> View<'a> {\n    fn text(&self) -> &'a str { self.text }\n}\nfn f(a: &'static u8, b: &'_ u8, c: &'x u8, d: 'a') {}\n";
        for (at, _) in text.match_indices("'a").take(3) {
            assert_eq!(prepare(text, at + 1).unwrap().unwrap()["placeholder"], "'a");
            for new_name in ["'b", "b"] {
                let edits = edits(text, at + 1, new_name).unwrap().unwrap();
                assert_eq!(edits.len(), 3);
                assert!(edits.iter().all(|edit| edit["newText"] == "'b"));
            }
            assert!(edits(text, at, "static").unwrap().is_err() && edits(text, at, "1").unwrap().is_err());
        }
        for (name, message) in
            [("'static", "Cannot rename reserved lifetime ''static'"), ("'_", "Cannot rename reserved lifetime ''_'"), ("'x", "Cannot rename `'x`: nothing around it declares it")]
        {
            assert_eq!(prepare(text, text.find(name).unwrap() + 1).unwrap().unwrap_err().message, message);
        }
        assert!(prepare(text, text.find("'a')").unwrap() + 1).is_none() && prepare(text, text.find("View").unwrap()).is_none());
    }
}
