/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Hover assembly helpers: associated return types, doc link resolution and doc links.

use super::{associated_return, binding_text, imported_path, join_url, primitive_item_url, primitive_of_impl};

#[test]
fn test_associated_return_type_is_named_at_the_call() {
    assert_eq!(associated_return("fn extract(&self) -> Self::Item", Some("i32")).as_deref(), Some("`Self::Item` = `i32`"));
    assert_eq!(associated_return("fn len(&self) -> usize", Some("usize")), None);
    assert_eq!(associated_return("fn extract(&self) -> Self::Item", Some("fn(&Container) -> i32 {Container::extract}")), None);
}

#[test]
fn test_imports_and_relative_links_resolve() {
    let src = "use core::ops::Index;\nuse crate::raw::{RawVec, Cap};\nfn f() {}\n";
    assert_eq!(imported_path(src, "Index").as_deref(), Some("core::ops::Index"));
    assert_eq!(imported_path(src, "RawVec::new").as_deref(), Some("crate::raw::RawVec::new"));
    assert_eq!(imported_path(src, "Missing"), None);
    let raw = "use old::r#gen;\nuse old::{r#type::{Made}, r#type};\n";
    assert_eq!(imported_path(raw, "gen::make").as_deref(), Some("old::gen::make"));
    assert_eq!(imported_path(raw, "r#type::make").as_deref(), Some("old::r#type::make"));
    let base = "https://doc.rust-lang.org/stable/core/option/enum.Option.html#method.map";
    assert_eq!(join_url(base, "../../std/string/struct.String.html").as_deref(), Some("https://doc.rust-lang.org/stable/std/string/struct.String.html"));
}

#[test]
fn an_item_of_a_primitive_type_is_on_the_page_of_that_type() {
    for (path, primitive) in [
        ("core::str::<impl str>::trim", Some("str")),
        ("core::num::<impl u32>::MAX", Some("u32")),
        ("core::slice::<impl [T]>::first", Some("slice")),
        ("core::slice::<impl [[T; N]]>::as_flattened", Some("slice")),
        ("core::array::<impl [T; N]>::map", Some("array")),
        ("core::array::<impl [[T; M]; N]>::transpose", Some("array")),
        ("core::ptr::const_ptr::<impl *const T>::is_null", Some("pointer")),
        // Items of types that are not primitive, and an item in a module of a primitive's name.
        ("alloc::boxed::<impl Box<T>>::leak", None),
        ("core::option::Option::<T>::map", None),
        ("core::str::from_utf8", None),
    ] {
        assert_eq!(primitive_of_impl(path), primitive, "{path}");
    }
    let page = "https://doc.rust-lang.org/nightly/core/primitive.";
    assert_eq!(primitive_item_url("slice::len").unwrap(), format!("{page}slice.html#method.len"));
    assert_eq!(primitive_item_url("u32::MAX").unwrap(), format!("{page}u32.html#associatedconstant.MAX"));
    assert_eq!(primitive_item_url("str::pattern::Pattern"), None);
    assert_eq!(primitive_item_url("vec::Vec"), None);
    assert_eq!(primitive_item_url("r#fn::call").unwrap(), format!("{page}fn.html#method.call"));
}

#[test]
fn a_binding_is_shown_as_it_is_written() {
    for (line, col, name, shown) in [
        ("    let mut r#gen = 1;", 13, "gen", "let mut r#gen: u8"),
        ("    let gen = 1;", 9, "gen", "let gen: u8"),
        ("fn f(r#type: u8) {}", 6, "type", "r#type: u8"),
        ("make!(one)", 1, "two", "two: u8"),
    ] {
        assert_eq!(binding_text(line, col, name, "u8").as_deref(), Some(shown), "{line}");
    }
}
