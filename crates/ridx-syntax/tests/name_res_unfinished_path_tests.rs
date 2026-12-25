/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A path being typed, `parts::` with no name after it, goes on from a module or a type: its last name is not the
//! function, macro or value of that name.

use ridx_syntax::name_res::{CrateDefMap, Edition, ItemKind, MemItemDb, MemSourceDb, ModuleTree, ResTarget};

/// The kind of the item each `parts` marked with `$` in `marked` names.
fn kinds_at(marked: &str) -> Vec<ItemKind> {
    let mut db = MemItemDb::new();
    let app = db.add_crate("app", Edition::Edition2021);
    let mut sources = MemSourceDb::new();
    let file = sources.add_file("src/lib.rs", marked.replace('$', ""));
    let modules = ModuleTree::build(&db, &sources, app, file);
    let resolved = CrateDefMap::build(&db, &sources, &modules).resolve_file_paths(&db, &sources, &modules, file);
    let places = marked.match_indices('$').enumerate().map(|(before, (at, _))| (at - before) as u32);
    places
        .map(|at| match resolved.ref_at_offset(at).unwrap_or_else(|| panic!("nothing is named at {at} of {marked}")).target {
            ResTarget::Def { kind, .. } => kind,
            other => panic!("{other:?} at {at} of {marked}"),
        })
        .collect()
}

const PARTS: &str = "mod parts { pub fn all() {} pub mod inner {} }\nfn parts() {}\n";

#[test]
fn a_path_that_ends_with_colons_names_a_module_in_an_expression() {
    assert_eq!(kinds_at(&format!("{PARTS}fn typed() {{ $parts:: }}\nfn done() {{ $parts() }}\n")), [ItemKind::Mod, ItemKind::Fn]);
    assert_eq!(kinds_at(&format!("{PARTS}fn typed() {{ $parts::$inner:: }}\n")), [ItemKind::Mod, ItemKind::Mod]);
    assert_eq!(kinds_at(&format!("{PARTS}fn typed() {{\n    $parts::\n    let next = $parts();\n}}\n")), [ItemKind::Mod, ItemKind::Fn]);
}

#[test]
fn a_path_that_ends_with_colons_names_a_module_in_a_macro_call() {
    assert_eq!(kinds_at(&format!("{PARTS}fn typed() {{ show!($parts::); }}\nfn done() {{ show!($parts()); }}\n")), [ItemKind::Mod, ItemKind::Fn]);
}

#[test]
fn a_use_that_ends_with_colons_names_a_module() {
    assert_eq!(kinds_at(&format!("{PARTS}use $parts::;\n")), [ItemKind::Mod]);
    assert_eq!(kinds_at(&format!("{PARTS}use $parts::$inner::;\n")), [ItemKind::Mod, ItemKind::Mod]);
    assert_eq!(kinds_at(&format!("{PARTS}use $parts::{{all, $inner::}};\n")), [ItemKind::Mod, ItemKind::Mod]);
}

#[test]
fn what_follows_a_path_that_ends_with_colons_is_read_as_before() {
    // The rest of a signature, the bounds in it, and the items behind it.
    for typed in ["-> Option<$parts::> where T: Of { $parts() }", "-> Result<$parts::, T> { $parts() }", "(_: $parts::, _: T) { $parts() }", "{ let made: $parts:: = 1; $parts() }"]
    {
        let signature = if typed.starts_with('(') { String::new() } else { "() ".to_string() };
        assert_eq!(kinds_at(&format!("{PARTS}trait Of {{}}\nfn typed<T>{signature}{typed}\nfn done() {{ $parts() }}\n")), [ItemKind::Mod, ItemKind::Fn, ItemKind::Fn], "{typed}");
    }
}
