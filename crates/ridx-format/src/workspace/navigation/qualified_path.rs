/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The parts of a qualified item path: the type and the trait of `<Type as Trait>::name`, the trait of
//! `module::<impl Trait for Type>::name`, and the crate the item is in.

/// The index of the `>` that closes the `<` the string starts with, and of the ` as ` between the
/// type and the trait, both at the nesting depth of that first `<`.
fn split_qualified(path: &str) -> Option<(usize, usize)> {
    if !path.starts_with('<') {
        return None;
    }
    let (mut depth, mut sep) = (0usize, None);
    let bytes = path.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'<' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {}
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return sep.map(|s| (s, i));
                }
            }
            b' ' if depth == 1 && sep.is_none() && path[i..].starts_with(" as ") => sep = Some(i),
            _ => {}
        }
    }
    None
}

/// Splits `<Type as Trait>::tail` into `(Type, Trait, ::tail)`.
pub(super) fn split_qualified_parts(path: &str) -> Option<(&str, &str, &str)> {
    let (sep, close) = split_qualified(path)?;
    Some((&path[1..sep], &path[sep + 4..close], &path[close + 1..]))
}

/// Extracts the implemented trait from either `<Type as Trait>::tail` or `[module::]<impl Trait for Type>::tail`.
pub(crate) fn extract_impl_trait(path: &str) -> Option<&str> {
    if let Some((_, tr, _)) = split_qualified_parts(path) {
        return Some(tr);
    }
    let idx = path.find("<impl ")?;
    if idx > 0 && !path[..idx].ends_with("::") {
        return None;
    }
    let rest = &path[idx..];
    let bytes = rest.as_bytes();
    let (mut depth, mut for_pos, mut close) = (0usize, None, None);
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'<' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {}
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            b' ' if depth == 1 && for_pos.is_none() && rest[i..].starts_with(" for ") => for_pos = Some(i),
            _ => {}
        }
    }
    let (fp, _cl) = (for_pos?, close?);
    Some(rest[6..fp].trim())
}

fn first_ident_segment(s: &str) -> Option<&str> {
    let mut t = s.trim_start();
    loop {
        if let Some(rest) = t.strip_prefix('&') {
            t = rest.trim_start();
            if let Some(after_lt) = t.strip_prefix('\'') {
                t = after_lt.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_').trim_start();
            }
            if let Some(after_mut) = t.strip_prefix("mut ") {
                t = after_mut.trim_start();
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix(['(', '[', '*']) {
            t = rest.trim_start();
            continue;
        }
        if let Some(rest) = t.strip_prefix("mut ").or_else(|| t.strip_prefix("const ")).or_else(|| t.strip_prefix("dyn ")) {
            t = rest.trim_start();
            continue;
        }
        break;
    }
    let (seg, _) = t.split_once("::")?;
    let seg = seg.split(['<', '>', ' ', ')', ']']).next().unwrap_or(seg);
    (!seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then_some(seg)
}

fn crate_tier(c: &str) -> u8 {
    match c {
        "core" => 1,
        "alloc" => 2,
        "std" | "proc_macro" => 3,
        _ => 4,
    }
}

/// Extracts the root crate name that owns `path`, handling `<Type as Trait>::item` via Rust's
/// coherence hierarchy (`core < alloc < std < user_crate`).
pub(crate) fn extract_root_crate(path: &str) -> &str {
    if let Some((ty, tr, _)) = split_qualified_parts(path) {
        let c_ty = first_ident_segment(ty);
        let c_tr = first_ident_segment(tr);
        match (c_ty, c_tr) {
            (Some(ct), Some(cr)) => {
                if crate_tier(cr) > crate_tier(ct) {
                    return cr;
                }
                return ct;
            }
            (Some(ct), None) => return ct,
            (None, Some(cr)) => return cr,
            (None, None) => {}
        }
    }
    if let Some(inner) = path.strip_prefix('<') {
        if let Some(c) = first_ident_segment(inner) {
            return c;
        }
    }
    let seg = path.split("::").next().unwrap_or(path);
    seg.split(['<', '>', ' ']).next().unwrap_or(seg)
}

#[cfg(test)]
mod tests {
    use super::{extract_impl_trait, extract_root_crate, split_qualified_parts};

    #[test]
    fn nested_generics_and_arrows_do_not_end_the_type_early() {
        assert_eq!(split_qualified_parts("<Box<dyn Fn() -> u8> as Tr<U>>::call"), Some(("Box<dyn Fn() -> u8>", "Tr<U>", "::call")));
        assert_eq!(split_qualified_parts("<S as Tr"), None);
    }

    #[test]
    fn extract_root_crate_respects_coherence_hierarchy() {
        assert_eq!(extract_root_crate("<T as alloc::string::ToString>::to_string"), "alloc");
        assert_eq!(extract_root_crate("<alloc::string::String as core::ops::Deref>::deref"), "alloc");
        assert_eq!(extract_root_crate("<&[u8] as std::io::Write>::write_all"), "std");
        assert_eq!(extract_root_crate("<my_crate::stats::Stats as core::clone::Clone>::clone"), "my_crate");
        assert_eq!(extract_root_crate("<core::pin::Pin<&mut T> as async_rt::io::AsyncRead>::poll_read"), "async_rt");
        assert_eq!(extract_root_crate("core::task::poll::Poll::Ready"), "core");
    }

    #[test]
    fn only_the_impl_of_a_trait_names_one() {
        assert_eq!(extract_impl_trait("fmt_mod::<impl fmt_mod::Encoder for &mut core::fmt::Formatter<'a>>::EncodeMap"), Some("fmt_mod::Encoder"));
        assert_eq!(extract_impl_trait("ast::expr_ext::<impl ast::generated::nodes::BinExpr>::rhs"), None);
    }
}
