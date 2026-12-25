/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the source has at the place of a reference: the name of the target, or one that a `use … as` gives it. The place alone does
//! not tell. The uses of an item under another name were left out of its references, as was an ordinary name written with `r#`.

use super::HirVisitor;
use ridx_format::{raw_names, Written};
use rustc_span::{Span, Symbol};

impl HirVisitor<'_> {
    /// What the source has at `span` for something called `name`. `is_named_there`: the text stands for that alone, and not for a type
    /// alias of it.
    pub(crate) fn written(&self, span: Span, name: Symbol, is_named_there: bool) -> Written {
        let is_macro = span.from_expansion();
        let span = if is_macro { span.source_callsite() } else { span };
        let file = self.tcx.sess.source_map().lookup_source_file(span.lo());
        let (start, end) = (file.relative_position(span.lo()), file.relative_position(span.hi()));
        match file.src.as_deref().and_then(|text| text.get(start.0 as usize..end.0 as usize)) {
            Some(text) if raw_names::is_token_of(text, name.as_str()) => Written::Name,
            Some(text) if is_named_there && !is_macro && !self.in_derived_impl && is_name(text) => Written::OtherName,
            _ => Written::Unknown,
        }
    }
}

/// Whether `text` is a name that an item can have, and not one of the keywords in paths.
pub(crate) fn is_name(text: &str) -> bool {
    raw_names::token_at(text, 0).is_some_and(|name| name == (0..text.len())) && !matches!(text, "Self" | "self" | "super" | "crate" | "_")
}

#[cfg(test)]
mod tests {
    use super::is_name;

    #[test]
    fn a_name_is_one_word() {
        for text in ["made", "r#type", "_made", "Вид"] {
            assert!(is_name(text), "{text}");
        }
        for text in ["Self", "self", "super", "crate", "_", "", "?", "a::b", "made()", " made", "x.y", "1u8"] {
            assert!(!is_name(text), "{text}");
        }
    }
}
