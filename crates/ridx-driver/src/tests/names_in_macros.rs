/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the names in the bodies of macros stand for (issue #148).

use super::import_groups::index_of;

/// Each name that the body of a macro has, with its line, and what it stands for there. `=` is in front of what the body declares.
fn names(code: &str) -> Vec<String> {
    let reader = index_of("names_in_macros", code);
    let lines: Vec<&str> = code.lines().collect();
    let mut found = std::collections::BTreeMap::<_, Vec<String>>::new();
    for name in reader.names_in_macros() {
        let (span, path) = (name.span(), reader.get_str(name.target_path_offset()));
        let text: String = lines[span.start_line() as usize - 1].chars().skip(span.start_col() as usize - 1).take((span.end_col() - span.start_col()) as usize).collect();
        assert_eq!(reader.get_file(span.file_id()).rsplit(['/', '\\']).next(), Some("lib.rs"));
        let declared = if name.is_declared_in_macro() { "=" } else { "" };
        found.entry((span.start_line(), span.start_col(), text)).or_default().push(format!("{declared}{path}"));
    }
    let shown = |((line, _, text), mut of): ((u32, u32, String), Vec<String>)| {
        of.sort();
        format!("{line} {text}: {}", of.join(", "))
    };
    found.into_iter().map(shown).collect()
}

#[test]
fn a_name_in_the_body_of_a_macro_stands_for_an_item() {
    let code = "pub struct Limit(pub u8);
pub const CEILING: u8 = 9;
pub trait Wide { type Unit; const WIDTH: usize; fn width(&self) -> usize; }
macro_rules! limits { ($($name:ident),*) => { $(pub fn $name() -> Limit { $crate::Limit(CEILING) })* }; }
limits!(low, high);
macro_rules! widths {
    ($($t:ty),*) => { $(impl Wide for $t {
        type Unit = u8;
        const WIDTH: usize = 1;
        fn width(&self) -> usize { <Self as Wide>::WIDTH }
    })* };
}
widths!(u8, Limit);
macro_rules! sum { ($($x:expr),*) => { 0 $(+ $x.width())* }; (never) => { Limit(0) }; }
macro_rules! shown { ($x:expr) => { format!(\"{} {CEILING:?} {CEILING}\", sum!($x, low())) }; }
pub fn f() -> String { shown!(1u8) }
";
    let expected = [
        "4 Limit: Limit",
        "4 Limit: Limit",
        "4 CEILING: CEILING",
        "7 Wide: Wide",
        "8 Unit: =<Limit as Wide>::Unit, =<u8 as Wide>::Unit",
        "9 WIDTH: =<Limit as Wide>::WIDTH, =<u8 as Wide>::WIDTH",
        "10 width: =<Limit as Wide>::width, =<u8 as Wide>::width",
        "10 Wide: Wide",
        "10 WIDTH: Wide::WIDTH",
        "14 width: <Limit as Wide>::width, <u8 as Wide>::width",
        "15 CEILING: CEILING",
        "15 CEILING: CEILING",
        "15 sum: sum",
        "15 low: low",
    ];
    assert_eq!(names(code), expected);
}

#[test]
fn a_name_in_the_body_of_a_macro_stands_for_a_part_of_an_item() {
    let code = "pub mod tools {
    pub fn make() -> u8 { 1 }
    pub struct Spare { pub amount: usize, pub kind: Kind }
    pub enum Kind { Fast, Slow { delay: u8 } }
}
macro_rules! spare {
    ($amount:expr) => {{ use $crate::tools::{Kind, Spare as Made}; let kind = Kind::Fast; Made { amount: $amount, kind } }};
}
macro_rules! amount { ($spare:expr) => { match $spare {
    tools::Spare { amount, kind: tools::Kind::Fast } => amount,
    tools::Spare { kind: tools::Kind::Slow { delay }, .. } => delay as usize + usize::from(tools::make()),
} }; }
macro_rules! id { ($name:ident) => {
    pub struct $name { inner: u32 }
    impl $name { pub fn raw(&self) -> u32 { self.inner } }
}; }
id!(User);
id!(Post);
pub struct Text<'t, T>(&'t str, T);
macro_rules! first { () => { pub fn first(&self) -> (&'t str, &T) { (self.0, &self.1) } }; }
impl<'t, T> Text<'t, T> { first!(); }
pub fn f(user: User) -> usize {
    let step = 2;
    macro_rules! next { ($x:expr) => { $x + step }; }
    next!(amount!(spare!(1))) + user.raw() as usize
}
";
    let expected = [
        "7 tools: tools",
        "7 Kind: tools::Kind",
        "7 Spare: tools::Spare",
        "7 kind: =kind",
        "7 Kind: tools::Kind",
        "7 Fast: tools::Kind::Fast",
        "7 Made: tools::Spare",
        "7 amount: tools::Spare::amount",
        "7 kind: kind, tools::Spare::kind",
        "10 tools: tools",
        "10 Spare: tools::Spare",
        "10 amount: =amount, tools::Spare::amount",
        "10 kind: tools::Spare::kind",
        "10 tools: tools",
        "10 Kind: tools::Kind",
        "10 Fast: tools::Kind::Fast",
        "10 amount: amount",
        "11 tools: tools",
        "11 Spare: tools::Spare",
        "11 kind: tools::Spare::kind",
        "11 tools: tools",
        "11 Kind: tools::Kind",
        "11 Slow: tools::Kind::Slow",
        "11 delay: =delay, tools::Kind::Slow::delay",
        "11 delay: delay",
        "11 from: core::convert::num::<impl core::convert::From<u8> for usize>::from",
        "11 tools: tools",
        "11 make: tools::make",
        "14 inner: =Post::inner, =User::inner",
        "15 raw: =Post::raw, =User::raw",
        "15 inner: Post::inner, User::inner",
        "20 first: =Text::<'t, T>::first",
        "20 't: Text<'t, T>::'t",
        "20 T: Text<'t, T>::T",
        "24 step: step",
    ];
    assert_eq!(names(code), expected);
}

/// The places where `code` names `target` by its own name, but for its declaration: lines and columns.
fn places_of(name: &str, code: &str, target: &str) -> Vec<(u32, u32)> {
    let reader = index_of(name, code);
    let named = reader.references().iter().filter(|r| r.written() == ridx_format::Written::Name && reader.get_str(r.target_path_offset()) == target);
    let mut found: Vec<_> = named.map(|r| (r.span().start_line(), r.span().start_col())).collect();
    found.sort_unstable();
    found
}

/// For the second use of tokens that a macro takes the compiler has the place of `$field`.
#[test]
fn a_name_that_a_call_gives_is_where_the_call_has_it() {
    let code = "pub struct Of { pub first: u8, pub last: u8 }
macro_rules! shown { ($of:ident, $($field:tt).+) => {
    impl $of { pub fn shown(&self) -> (&'static str, u8) { (stringify!($($field).+), self.$($field).+) } }
}; }
shown!(Of, first);
macro_rules! wrap { (struct $of:ident<$($param:tt),*> item: $item:ty, all: $all:ty) => {
    pub struct $of<$($param),*>(pub $all);
    impl<$($param),*> Iterator for $of<$($param),*> { type Item = $item; fn next(&mut self) -> Option<$item> { self.0.pop() } }
}; }
wrap! {
    struct Nodes<N>
    item: N,
    all: Vec<N>
}
";
    assert_eq!(places_of("given_names", code, "Of::first"), [(5, 12)]);
    // Not at the name of the macro, nor in the call that stands before it in the body.
    let calls = "pub struct Of { pub first: u8, pub last: u8 }
macro_rules! id { ($of:expr) => { $of }; }
macro_rules! first { ($of:expr, $crate_field:tt) => { (id!(stringify!(first)), $of.$crate_field, $of.$crate_field) }; }
pub fn f(of: Of) -> (&'static str, u8, u8) { first!(of, first) }
";
    assert_eq!(places_of("given_beside_calls", calls, "Of::first"), [(4, 57)]);
    // Both items have a parameter of the one name.
    let reader = index_of("given_parameters", code);
    let declared = reader.definitions().iter().filter(|def| reader.get_str(def.name_offset()) == "N").map(|def| (def.span().start_line(), def.span().start_col()));
    assert_eq!(declared.collect::<Vec<_>>(), [(11, 18), (11, 18)]);
}

/// One name declares a trait and a macro that is called by it.
#[test]
fn the_call_of_a_macro_is_known_beside_what_it_makes() {
    let code = "macro_rules! template { (pub trait $name:ident $body:tt) => {
    macro_rules! $name { ($of:ty) => { impl $name for $of {} }; }
    pub trait $name $body
}; }
template! { pub trait Walk {} }
Walk!(u8);
";
    let reader = index_of("macro_and_trait", code);
    let there = |kind: ridx_format::DefKind| {
        let found = reader.references().iter().filter(|r| ridx_format::DefKind::from(r.kind) == kind && r.span().start_line() == 6);
        found.map(|r| (r.span().start_col(), r.span().end_col())).collect::<Vec<_>>()
    };
    assert_eq!(there(ridx_format::DefKind::Macro), [(1, 5)]);
    assert_eq!(there(ridx_format::DefKind::Trait), [(1, 10)]);
}
