/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The paths the index holds.
//!
//! The compiler prints an item of the crate it compiles from the root of that crate (`parse::Tree`) and an item of any
//! other crate with the name of its crate in front (`serde::de::Error`). An item at the root that has the name of a crate
//! makes the two look alike. In the crate `config`, `config::load` is a function of the module `config`, and for every
//! other crate it is a function at the root. In a crate `app` that uses `config` and has a module `config` of its own, it
//! is a function of either. Such an item, and all that is in it, is recorded the way other crates name it,
//! `config::config::load` and `app::config::load`. A path that starts with the name of the crate then always starts at
//! its root, one that starts with the name of another crate is that crate's, and any other is relative to the root.
//!
//! The compiler writes `r#gen` in a crate of an edition where `gen` is a keyword. The index holds the name plain, see
//! `ridx_format::raw_names`.

use ridx_format::raw_names;
use rustc_hir::def::DefKind;
use rustc_middle::ty::{print, TyCtxt};
use rustc_span::def_id::{DefId, LocalDefId, CRATE_DEF_ID, LOCAL_CRATE};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::HashSet;
use std::fmt::Display;
use std::rc::Rc;

/// The path of an item.
pub(crate) fn item_path(tcx: TyCtxt<'_>, did: DefId) -> String {
    in_full(tcx, || compiler_path(tcx, did))
}

/// The path of an item as the compiler prints it for a crate of any edition, one of this crate always from the root.
pub(crate) fn compiler_path(tcx: TyCtxt<'_>, did: DefId) -> String {
    plain(print::with_no_visible_paths!(print::with_no_trimmed_paths!(tcx.def_path_str(did))))
}

/// The path of an import of this crate that is called `name` in the module `parent` (empty for the root).
pub(crate) fn child_path(tcx: TyCtxt<'_>, parent: &str, name: &str) -> String {
    let krate = tcx.crate_name(LOCAL_CRATE);
    match parent {
        "" if name == krate.as_str() || shared_with_crates(tcx).contains(name) => format!("{krate}::{name}"),
        "" => name.to_string(),
        _ => format!("{parent}::{name}"),
    }
}

/// The text of a type or a signature.
pub(crate) fn text(tcx: TyCtxt<'_>, value: impl Display) -> String {
    crate::sanitize::sanitize_type_name(&in_full(tcx, || plain(value.to_string())))
}

fn plain(printed: String) -> String {
    match raw_names::plain(&printed) {
        Cow::Owned(plain) => plain,
        Cow::Borrowed(_) => printed,
    }
}

/// The names of items at the root of this crate that a crate has too: this one, or one it is compiled with. An
/// `extern crate config;` is no such item, it is the name of the crate.
fn shared_with_crates(tcx: TyCtxt<'_>) -> Rc<HashSet<String>> {
    // The compiler gives every crate it compiles a thread of its own.
    thread_local!(static SHARED: OnceCell<Rc<HashSet<String>>> = const { OnceCell::new() });
    let find = || {
        let crates: HashSet<_> = tcx.crates(()).iter().chain([&LOCAL_CRATE]).map(|&krate| tcx.crate_name(krate)).collect();
        let is_item_at_root = |&item: &LocalDefId| tcx.opt_local_parent(item) == Some(CRATE_DEF_ID) && tcx.def_kind(item) != DefKind::ExternCrate;
        let items = tcx.hir_crate_items(()).definitions().filter(is_item_at_root);
        Rc::new(items.filter_map(|item| tcx.opt_item_name(item.to_def_id())).filter(|name| crates.contains(name)).map(|name| name.to_string()).collect())
    };
    SHARED.with(|shared| shared.get_or_init(find).clone())
}

/// What `show` prints, with the paths of the items that share their name with a crate in full.
fn in_full(tcx: TyCtxt<'_>, show: impl Fn() -> String) -> String {
    let shown = show();
    let shared = shared_with_crates(tcx);
    if !shared.iter().any(|name| words(&shown, name).next().is_some()) {
        return shown;
    }
    // Printed again with `crate` in front of the items of this crate, which tells them from those of the other crate.
    from_root(&print::with_crate_prefix!(show()), tcx.crate_name(LOCAL_CRATE).as_str(), &shared)
}

/// Takes the `crate` off the paths of a text, and puts the name of the crate there when a crate has the item's name too.
fn from_root(text: &str, krate: &str, shared: &HashSet<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for at in words(text, "crate") {
        out.push_str(&text[copied..at]);
        copied = at + "crate".len();
        if let Some(item) = text[copied..].strip_prefix("::") {
            if shared.contains(item.split(|c| !in_word(c)).next().unwrap_or_default()) {
                out.push_str(krate);
            } else {
                copied += "::".len();
            }
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Where a path of a text starts with the segment `name`.
fn words<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(name)
        .map(|(at, _)| at)
        .filter(move |&at| !text[..at].ends_with(|c: char| in_word(c) || matches!(c, ':' | '#' | '\'')) && !text[at + name.len()..].starts_with(in_word))
}

#[cfg(test)]
mod tests {
    use super::from_root;

    #[test]
    fn test_only_items_named_like_a_crate_have_the_name_of_theirs_in_front() {
        for (printed, recorded) in [
            ("crate", ""),
            ("crate::load", "load"),
            ("crate::config", "config::config"),
            ("crate::config::load", "config::config::load"),
            ("crate::configs::load", "configs::load"),
            ("crate::reader::config", "reader::config"),
            // The library of the same name.
            ("<config::Config as crate::Show>::show", "<config::Config as Show>::show"),
            ("<crate::config::Config as core::clone::Clone>::clone", "<config::config::Config as core::clone::Clone>::clone"),
            ("crate::reader::<impl crate::config::Config>::read", "reader::<impl config::config::Config>::read"),
            ("fn(&crate::config::Config, crate::Part) -> my_crate::X", "fn(&config::config::Config, Part) -> my_crate::X"),
            ("crates::X<crate::crate_items::Y>", "crates::X<crate_items::Y>"),
        ] {
            assert_eq!(from_root(printed, "config", &["config".to_string()].into()), recorded, "{printed}");
        }
        let shared = ["config".to_string(), "log".to_string()].into();
        for (printed, recorded) in [
            ("crate::config::load", "app::config::load"),
            ("config::load", "config::load"),
            ("fn(&crate::config::Config, config::Config) -> crate::Part", "fn(&app::config::Config, config::Config) -> Part"),
            ("<crate::log::Log as log::Log>::log", "<app::log::Log as log::Log>::log"),
            ("crate::logs::Log", "logs::Log"),
        ] {
            assert_eq!(from_root(printed, "app", &shared), recorded, "{printed}");
        }
    }
}
