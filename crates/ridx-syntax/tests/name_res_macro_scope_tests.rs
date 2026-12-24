/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which `macro_rules!` each module sees: those above it in the text, wherever the text goes on, and by a path only those that are
//! exported or that a `use` names.

use ridx_syntax::name_res::{
    CrateDefMap, CrateId, CrateSnapshot, Edition, FileId, GlobalDefId, ItemKind, MemItemDb, MemSourceDb, ModuleId, ModuleTree, OverlaySourceDb, OwnedDef, PathAnchor, PerNs,
    VisKind,
};
use ridx_syntax::parse;

const LIB: &str = "macro_rules! top { () => { 1 }; }
#[macro_use]
mod handing;
mod quiet;
pub mod user {
    macro_rules! own { () => { 1 }; }
    pub mod inner {}
}
macro_rules! late { () => { 1 }; }
make! { mod made; }
mod last;
";
const HANDING: &str = "macro_rules! handed { () => { 1 }; }\nmod closed { macro_rules! closed { () => { 1 }; } }\n";
const QUIET: &str = "#![macro_use]\nmacro_rules! quiet { () => { 1 }; }\n";

struct Sample {
    db: MemItemDb,
    sources: MemSourceDb,
    krate: CrateId,
    lib: FileId,
    last: FileId,
}

fn sample() -> Sample {
    let mut sources = MemSourceDb::new();
    let lib = sources.add_file("src/lib.rs", LIB);
    sources.add_file("src/handing.rs", HANDING);
    sources.add_file("src/quiet.rs", QUIET);
    let last = sources.add_file("src/last.rs", "pub fn last() {}\n");
    let mut db = MemItemDb::new();
    let krate = db.add_crate("app", Edition::Edition2021);
    db.set_crate_root_def(krate, GlobalDefId::new(krate, 0));
    Sample { db, sources, krate, lib, last }
}

/// The macros that the module at `path` sees by their place, with the bodies' texts.
fn seen(map: &CrateDefMap, tree: &ModuleTree, path: &str) -> Vec<String> {
    let scope = map.scope(tree.find_by_path(path).unwrap_or_else(|| panic!("no {path}")));
    let body = |local| map.local_macro_body(local).unwrap_or_default().replace("() => { 1 };", "").replace(' ', "");
    let mut names: Vec<String> = scope.by_place.iter().map(|(name, found)| format!("{}{}", name.as_str(), body(found.local))).collect();
    names.sort();
    names.iter().map(|name| name.replace("{}", "")).collect()
}

/// The map of the sample with other texts for some files.
fn with_texts(sample: &Sample, snapshot: &CrateSnapshot, texts: &[(FileId, &str)]) -> (CrateDefMap, ModuleTree) {
    let mut overlay = OverlaySourceDb::new(&sample.sources, sample.sources.len() as u32);
    for (file, text) in texts {
        overlay.set_file_override(*file, *text);
    }
    let trees: Vec<_> = texts.iter().map(|&(file, text)| (file, parse(text))).collect();
    let (new_tree, map) = snapshot.with_dirty_files(&sample.db, &overlay, overlay.dirty_files(), |asked| trees.iter().find(|(file, _)| *file == asked).map(|(_, tree)| tree));
    let tree = new_tree.unwrap_or_else(|| snapshot.mod_tree.clone());
    // The same as when all is read anew.
    let full_tree = ModuleTree::build(&sample.db, &overlay, sample.krate, sample.lib);
    let full = CrateDefMap::build_cached(&sample.db, &overlay, &full_tree, overlay.dirty_files(), |_| None);
    for module in ["crate", "crate::handing", "crate::quiet", "crate::user", "crate::user::inner", "crate::last"] {
        assert_eq!(seen(&map, &tree, module), seen(&full, &full_tree, module), "{module}");
    }
    (map, tree)
}

#[test]
fn a_module_sees_the_macros_above_it() {
    let sample = sample();
    let snapshot = CrateSnapshot::build_clean(&sample.db, &sample.sources, sample.krate, sample.lib);
    for (module, expected) in [
        ("crate", &["handed", "late", "quiet", "top"] as &[&str]),
        ("crate::handing", &["handed", "top"]),
        ("crate::handing::closed", &["closed", "handed", "top"]),
        ("crate::quiet", &["handed", "quiet", "top"]),
        ("crate::user", &["handed", "own", "quiet", "top"]),
        ("crate::user::inner", &["handed", "own", "quiet", "top"]),
        ("crate::last", &["handed", "late", "quiet", "top"]),
    ] {
        assert_eq!(seen(&snapshot.clean_def_map, &snapshot.mod_tree, module), expected, "{module}");
    }
}

#[test]
fn an_edit_changes_what_the_modules_below_it_see() {
    let sample = sample();
    let snapshot = CrateSnapshot::build_clean(&sample.db, &sample.sources, sample.krate, sample.lib);
    let edited = |old: &str, new: &str| {
        assert_eq!(LIB.matches(old).count(), 1, "{old}");
        LIB.replace(old, new)
    };
    let fresh = "macro_rules! fresh { () => { 1 }; }\n";
    let assert_seen = |texts: &[(FileId, &str)], in_user: &[&str], in_last: &[&str]| {
        let (map, tree) = with_texts(&sample, &snapshot, texts);
        assert_eq!(seen(&map, &tree, "crate::user"), in_user, "{texts:?}");
        assert_eq!(seen(&map, &tree, "crate::last"), in_last, "{texts:?}");
    };
    let above = edited("pub mod user", &format!("{fresh}pub mod user"));
    assert_seen(&[(sample.lib, &above)], &["fresh", "handed", "own", "quiet", "top"], &["fresh", "handed", "late", "quiet", "top"]);
    let below = edited("mod last;", &format!("{fresh}mod last;"));
    assert_seen(&[(sample.lib, &below)], &["handed", "own", "quiet", "top"], &["fresh", "handed", "late", "quiet", "top"]);
    let gone = edited("macro_rules! top { () => { 1 }; }\n", "");
    assert_seen(&[(sample.lib, &gone)], &["handed", "own", "quiet"], &["handed", "late", "quiet"]);
    let kept = edited("#[macro_use]\n", "");
    assert_seen(&[(sample.lib, &kept)], &["own", "quiet", "top"], &["late", "quiet", "top"]);
    // Of two with one name the one above counts, and the closer of those.
    let hidden = edited("macro_rules! late", "macro_rules! top { () => { 2 }; }\nmacro_rules! late");
    assert_seen(&[(sample.lib, &hidden)], &["handed", "own", "quiet", "top"], &["handed", "late", "quiet", "top{()=>{2};}"]);
    // An edit of another file leaves the places as they are.
    assert_seen(&[(sample.last, "pub fn last() {}\nfn more() {}\n")], &["handed", "own", "quiet", "top"], &["handed", "late", "quiet", "top"]);
}

#[test]
fn a_path_leads_to_exported_macros_and_those_named_by_a_use() {
    let text = "mod deep {
    macro_rules! hidden { () => { 1 }; }
    macro_rules! named { () => { 1 }; }
    pub(crate) use named;
    #[macro_export]
    macro_rules! exported { () => { 1 }; }
    pub(crate) mod all { pub(crate) use super::*; }
}
macro_rules! of_root { () => { 1 }; }
use deep::named as other;
";
    let mut sources = MemSourceDb::new();
    let lib = sources.add_file("src/lib.rs", text);
    let mut db = MemItemDb::new();
    let krate = db.add_crate("app", Edition::Edition2021);
    let tree = ModuleTree::build(&db, &sources, krate, lib);
    let map = CrateDefMap::build(&db, &sources, &tree);
    let leads_to = |path: &str| {
        let names: Vec<&str> = path.split("::").collect();
        let found = map.resolve_path(&db, &tree, tree.find_by_path("deep").unwrap(), PathAnchor::CrateRoot, &names).macros;
        found.map(|found| map.item_name(found.local).to_string())
    };
    for (path, expected) in [
        ("deep::hidden", None),
        ("deep::named", Some("named")),
        ("deep::all::named", Some("named")),
        ("deep::all::hidden", None),
        ("other", Some("named")),
        ("exported", Some("exported")),
        ("deep::exported", None),
        ("of_root", None),
    ] {
        assert_eq!(leads_to(path).as_deref(), expected, "{path}");
    }
}

#[test]
fn a_macro_seen_by_its_place_goes_before_one_with_a_path() {
    let text = "mod deep {
    macro_rules! named { () => { 1 }; }
    pub(crate) use named;
}
use deep::named;
macro_rules! named { () => { 2 }; }
#[macro_export]
macro_rules! exported { () => { 1 }; }
macro_rules! exported { () => { 2 }; }
mod below {}
";
    let mut sources = MemSourceDb::new();
    let lib = sources.add_file("src/lib.rs", text);
    let mut db = MemItemDb::new();
    let krate = db.add_crate("app", Edition::Edition2021);
    let tree = ModuleTree::build(&db, &sources, krate, lib);
    let map = CrateDefMap::build(&db, &sources, &tree);
    let body = |found: PerNs| found.macros.and_then(|found| map.local_macro_body(found.local)).unwrap_or_default().replace(' ', "");
    for name in ["named", "exported"] {
        for module in [ModuleId::ROOT, tree.find_by_path("below").unwrap()] {
            assert_eq!(body(map.resolve_name_in_module(&tree, module, name)), "{()=>{2};}", "{name}");
            assert_eq!(body(map.resolve_path(&db, &tree, module, PathAnchor::CrateRoot, &[name])), "{()=>{1};}", "crate::{name}");
        }
    }
}

#[test]
fn macros_of_a_crate_are_seen_everywhere_by_its_macro_use() {
    let declared = |attribute: &str| format!("{attribute}\nextern crate tools;\nmod deep {{}}\n");
    let mut db = MemItemDb::new();
    let (krate, tools) = (db.add_crate("app", Edition::Edition2021), db.add_crate("tools", Edition::Edition2021));
    db.add_extern_crate(krate, "tools", tools);
    db.set_crate_root_def(tools, GlobalDefId::new(tools, 0));
    for (number, name) in [(1, "first"), (2, "second")] {
        let id = GlobalDefId::new(tools, number);
        db.add_module_def(GlobalDefId::new(tools, 0), OwnedDef { id, name: name.into(), kind: ItemKind::Macro, vis: VisKind::Public, has_value_ctor: false });
    }
    for (attribute, expected) in [("#[macro_use]", [true, true]), ("#[macro_use(second)]", [false, true]), ("", [false, false])] {
        let mut sources = MemSourceDb::new();
        let lib = sources.add_file("src/lib.rs", declared(attribute));
        let tree = ModuleTree::build(&db, &sources, krate, lib);
        let map = CrateDefMap::build(&db, &sources, &tree);
        let deep = tree.find_by_path("deep").unwrap();
        assert_eq!(["first", "second"].map(|name| map.resolve_name_in_module(&tree, deep, name).macros.is_some()), expected, "{attribute}");
        // The same for a map that is made from the index.
        let mut snapshot = CrateSnapshot::build_clean(&db, &sources, krate, lib);
        snapshot.clean_def_map.prelude.clear();
        snapshot.bind_macros_of_crates(&db, &parse(&declared(attribute)));
        assert_eq!(["first", "second"].map(|name| snapshot.clean_def_map.prelude.contains_key(name)), expected, "{attribute}");
    }
    // All of them and none of them are told apart when the attribute is edited.
    for (old, new, is_seen) in [("#[macro_use]", "#[macro_use()]", false), ("#[macro_use()]", "#[macro_use]", true)] {
        let mut sources = MemSourceDb::new();
        let lib = sources.add_file("src/lib.rs", declared(old));
        let snapshot = CrateSnapshot::build_clean(&db, &sources, krate, lib);
        let text = declared(new);
        let mut overlay = OverlaySourceDb::new(&sources, sources.len() as u32);
        overlay.set_file_override(lib, text.as_str());
        let parsed = parse(&text);
        let (_, map) = snapshot.with_dirty_files(&db, &overlay, overlay.dirty_files(), |_| Some(&parsed));
        assert_eq!(map.prelude.contains_key("first"), is_seen, "{old} to {new}");
    }
}
