/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether a new `impl From<field_ty> for Name` would overlap an existing conversion (E0119).

use super::action_generics_sub::{parse_generics_list, GenKind};
use super::action_parse::is_ident_byte;
use super::action_parse_items::{contains_word, skip_balanced};

/// A type as the index names it, with every path cut to its last segment and whitespace dropped (`::std::sync::Arc<a::B>`
/// → `Arc<B>`).
fn strip_paths(t: &str) -> String {
    let short = ridx_format::item_path::short(&t.split_whitespace().collect::<String>());
    // The `::` that a path may start with.
    ridx_format::raw_names::plain(&short.replace("::", "")).into_owned()
}

/// Whether the (masked) text implements `From<A>` or `TryFrom<A>` for `type_name` with an `A` that a new
/// `From<field_ty>` would overlap: `A` is `field_ty` (paths aside) or names one of that impl's own type parameters.
/// A `TryFrom<field_ty>` overlaps too, as std derives it from the new `From`. Other conversions (`From<Name> for
/// usize`, `From<Other> for Name`) leave room for it.
pub(crate) fn doc_has_conflicting_conversion(masked: &str, type_name: &str, field_ty: &str) -> bool {
    let want = strip_paths(field_ty);
    let mb = masked.as_bytes();
    let mut i = 0usize;
    while let Some(at) = masked[i..].find("impl").map(|p| i + p) {
        i = at + 4;
        if (at > 0 && is_ident_byte(mb[at - 1])) || mb.get(at + 4).is_some_and(|c| is_ident_byte(*c)) {
            continue;
        }
        let Some(bo) = masked[at..].find('{').map(|p| at + p) else { break };
        let hdr = &masked[at + 4..bo];
        let (gens, rest) = match hdr.trim_start().strip_prefix('<') {
            Some(_) => {
                let start = at + 4 + (hdr.len() - hdr.trim_start().len());
                let Some(end) = skip_balanced(mb, start, b'<', b'>') else { continue };
                (&masked[start + 1..end - 1], &masked[end..bo])
            }
            None => ("", hdr),
        };
        let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
        let Some((trait_part, self_part)) = rest.split_once(" for ") else { continue };
        let self_base = self_part.split(['<', ' ']).find(|s| !s.is_empty()).unwrap_or("");
        if !self_base.rsplit("::").next().is_some_and(|name| ridx_format::raw_names::is_token_of(name, type_name)) {
            continue;
        }
        let trait_part = trait_part.trim();
        let name = trait_part.split('<').next().unwrap_or("").trim().rsplit("::").next().unwrap_or("");
        if !matches!(name, "From" | "TryFrom") {
            continue;
        }
        let Some(raw_arg) = trait_part.find('<').and_then(|p| trait_part[p + 1..].strip_suffix('>')) else { continue };
        let arg = strip_paths(raw_arg);
        if arg == want {
            return true;
        }
        // A generic argument overlaps when it can be the field's type: a bare parameter (`From<T>`), or one under the
        // same outer type (`From<Vec<T>>` against `Vec<u8>`); `From<ComponentIdFor<T>>` never is `usize`.
        let params: Vec<String> = parse_generics_list(gens).into_iter().filter(|g| g.kind == GenKind::Type).map(|g| g.name).collect();
        if params.iter().any(|p| contains_word(raw_arg, p)) && (params.iter().any(|p| *p == head(&arg)) || head(&arg) == head(&want)) {
            return true;
        }
    }
    false
}

/// A type's outer constructor: its name before any generic arguments, or its first symbol (`&`, `(`, `[`, `*`).
fn head(t: &str) -> &str {
    if t.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        t.split(['<', '(']).next().unwrap_or(t)
    } else {
        &t[..t.chars().next().map_or(0, char::len_utf8)]
    }
}

#[cfg(test)]
mod tests {
    use super::doc_has_conflicting_conversion;

    #[test]
    fn test_only_an_overlapping_conversion_conflicts() {
        let other = "impl From<ComponentId> for usize { fn from(c: ComponentId) -> usize { c.0 } }\nimpl From<u8> for ComponentId { fn from(v: u8) -> Self { Self(v as usize) } }";
        assert!(!doc_has_conflicting_conversion(other, "ComponentId", "usize"));
        assert!(doc_has_conflicting_conversion("impl core::convert::From<usize> for ComponentId {}", "ComponentId", "usize"));
        assert!(doc_has_conflicting_conversion("impl TryFrom<std::sync::Arc<a::B>>\n for Name { }", "Name", "Arc<B>"));
        assert!(doc_has_conflicting_conversion("impl<T: Into<usize>> From<T> for ComponentId {}", "ComponentId", "usize"));
        assert!(!doc_has_conflicting_conversion("impl From<usize> for OtherId {}", "ComponentId", "usize"));
        assert!(!doc_has_conflicting_conversion("impl<T: Component> From<ComponentIdFor<'_, T>> for ComponentId {}", "ComponentId", "usize"));
        assert!(doc_has_conflicting_conversion("impl<T> From<Vec<T>> for Ids {}", "Ids", "Vec<u8>"));
        assert!(doc_has_conflicting_conversion("impl<'a, T> From<&'a T> for Ids {}", "Ids", "&'static str"));
        assert!(doc_has_conflicting_conversion("impl From<u8> for old::r#type {}", "type", "u8"));
        assert!(doc_has_conflicting_conversion("impl From<::std::vec::Vec<r#made>> for Name {}", "Name", "Vec<made>"));
        assert!(!doc_has_conflicting_conversion("impl From<::std::vec::Vec<r#type>> for Name {}", "Name", "Vec<types>"));
        assert!(!doc_has_conflicting_conversion("impl From<u8> for r#typed {}", "type", "u8"));
    }
}
