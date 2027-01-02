/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Exports of a small workspace, read back with the `scip` crate as another tool would.

use super::*;
use crate::indexer::driver::find_driver_binary;
use crate::indexer::orchestrate::try_run_indexing;
use crate::indexer::tests::failed_build_tests::{index_opts, write};
use crate::indexer::tests::{lock_indexer_test, new_test_dir};
use scip::types::Index;
use std::path::PathBuf;

const SHAPES: &str = r#"#[macro_export]
macro_rules! twice { ($e:expr) => { $e * 2 }; }
macro_rules! unit {
    ($n:ident) => { pub fn $n() -> u32 { 1 } };
}
unit!(
    metre
);
#[derive(Clone)]
pub struct Side(pub u32);
pub trait Area { fn area(&self) -> u32; }
impl Area for Side { fn area(&self) -> u32 { self.0 } }
impl Area for u32 { fn area(&self) -> u32 { *self } }
impl Area for Vec<u32> { fn area(&self) -> u32 { 0 } }
impl From<Side> for Vec<u32> { fn from(s: Side) -> Self { vec![s.0] } }
pub fn r#loop() {}
#[allow(non_snake_case)]
pub mod HTTP { pub fn get() {} }
pub fn first(second: u32) -> u32 { second } pub fn second() {}
pub mod wire {
    pub struct Wire {
        pub(in crate::wire) id: u32,
    }
}
pub fn r#mut() {}
pub static mut COUNT: u32 = 0;
pub fn third(callback: fn(fourth: u32)) { callback(1) } pub fn fourth() {}
pub const unsafe extern "C" fn konst() {}
pub struct C;
pub struct Boxed<T, const N: usize>(pub [T; N]);
impl<T, const N: usize> Boxed<T, N> {
    pub fn unwrap(self) -> [T; N] { self.0 }
}
impl Default for C {
    fn default() -> Self { C }
}
pub fn union() {}
pub fn safe() {}
pub /* scope */ (crate) fn scoped() {}
pub fn commented(a: u8 /* outer /* inner */ { // harmless */) -> u8 { a }
pub extern r"C" fn raw_abi() {}
pub fn array<const N: usize>() {} pub const N: usize = 1;
pub fn /* comment */ documented() {}
pub struct Frames {
    impl_stack: u32,
}
"#;
const LIB: &str = "pub use my_shapes::metre as one;\npub mod user;\n";
const USER: &str = r#"use crate::one as meter;
use my_shapes::{twice as double, Area, Side};
pub fn total(side: Side) -> u32 {
    let ж = side.area(); let sum = ж + meter();
    my_shapes::r#loop(); my_shapes::HTTP::get();
    double!(sum)
}
pub fn outer() -> u32 {
    fn id<T: Copy, const N: usize>(x: T) -> T { let _ = N; x }
    id::<u32, 1>(1)
}
"#;

/// An indexed workspace of two crates: `my-shapes`, and `app` that uses it through renamed imports.
fn indexed(name: &str) -> Option<(crate::indexer::tests::TestDir, PathBuf, WorkspaceIndex)> {
    let driver = find_driver_binary()?;
    let dir = new_test_dir(name);
    let (root, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"shapes\", \"app\"]\nresolver = \"2\"\n");
    write(&root, "shapes/Cargo.toml", "[package]\nname = \"my-shapes\"\nversion = \"0.3.0\"\nedition = \"2021\"\n");
    write(&root, "shapes/src/lib.rs", SHAPES);
    write(&root, "app/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nmy-shapes = { path = \"../shapes\" }\n");
    write(&root, "app/src/lib.rs", LIB);
    write(&root, "app/src/user.rs", USER);
    let out = try_run_indexing(index_opts(&root, &cas, &driver)).expect("index").variant_out_dir;
    let ws = WorkspaceIndex::open(&out).expect("open");
    Some((dir, root, ws))
}

fn read(path: &Path) -> Index {
    Index::parse_from_bytes(&std::fs::read(path).unwrap()).unwrap()
}

fn doc<'i>(index: &'i Index, name: &str) -> &'i Document {
    index.documents.iter().find(|d| d.relative_path == name).unwrap_or_else(|| panic!("no document {name}"))
}

/// The occurrences at the `nth` place `text` is written in `source`: (symbol without its package, roles), by symbol.
fn at(document: &Document, source: &str, text: &str, nth: usize) -> Vec<(String, i32)> {
    let start = source.match_indices(text).nth(nth).unwrap_or_else(|| panic!("no {text} number {nth}")).0;
    let line = source[..start].matches('\n').count();
    let col = start - source[..start].rfind('\n').map_or(0, |i| i + 1);
    let range = [line as i32, col as i32, (col + text.len()) as i32];
    let found = document.occurrences.iter().filter(|o| o.range == range);
    let short = |s: &str| s.strip_prefix("rust-intelligence cargo ").unwrap_or(s).to_string();
    found.map(|o| (short(&o.symbol), o.symbol_roles)).collect()
}

const DEFINITION: i32 = SymbolRole::Definition as i32;
const IMPORT: i32 = SymbolRole::Import as i32;

#[test]
fn test_an_export_links_two_crates() {
    let _lock = lock_indexer_test();
    let Some((dir, root, ws)) = indexed("ridx_scip_export") else { return };
    let output = dir.0.join("out.scip");
    let done = export(&ws, &root, &output).unwrap();
    let index = read(&output);
    assert_eq!((done.documents, done.changed.len(), done.bytes), (3, 0, std::fs::metadata(&output).unwrap().len()));
    assert_eq!(done.occurrences, index.documents.iter().map(|d| d.occurrences.len()).sum::<usize>());
    assert_eq!(index.metadata.tool_info.name, "ridx");
    let names: Vec<&str> = index.documents.iter().map(|d| d.relative_path.as_str()).collect();
    assert_eq!(names, ["app/src/lib.rs", "app/src/user.rs", "shapes/src/lib.rs"]);

    let (shapes, user) = (doc(&index, "shapes/src/lib.rs"), doc(&index, "app/src/user.rs"));
    let one = |s: &str, role: i32| vec![(s.to_string(), role)];
    let (twice, metre, raw) = ("my-shapes 0.3.0 my_shapes/twice!", "my-shapes 0.3.0 my_shapes/metre().", "my-shapes 0.3.0 my_shapes/`r#loop`().");
    assert_eq!(at(shapes, SHAPES, "twice", 0), one(twice, DEFINITION));
    assert_eq!(at(shapes, SHAPES, "metre", 0), one(metre, DEFINITION));
    assert_eq!(at(shapes, SHAPES, "r#loop", 0), one(raw, DEFINITION));
    // The import names the macro by its own name, and the uses by the new one.
    assert_eq!(at(user, USER, "twice", 0), one(twice, IMPORT));
    assert_eq!(at(user, USER, "double", 1), one(twice, 0));
    assert_eq!(at(user, USER, "meter", 1), one(metre, 0));
    assert_eq!(at(user, USER, "r#loop", 0), one(raw, 0));
    assert_eq!(at(user, USER, "Side", 1), one("my-shapes 0.3.0 my_shapes/Side#", 0));
    // The method of the implementation the receiver has, not the trait's, whose name both implementations share.
    let area = at(user, USER, "area", 0);
    assert!(area.len() == 1 && area[0].0.contains("impl#[") && area[0].0.contains("Side") && area[0].0.ends_with("area()."), "{area:?}");

    // Columns are UTF-8 bytes: a two-byte name stands before `sum` on that line.
    let name = |text: &str, nth| at(user, USER, text, nth).pop().unwrap_or_else(|| panic!("no occurrence of {text}"));
    assert_eq!(name("sum", 0).1, DEFINITION);
    assert!(name("sum", 0).0.starts_with("local ") && name("sum", 1) == (name("sum", 0).0, 0), "a local and its use");
    assert_eq!(name("ж", 1), (name("ж", 0).0, 0));

    // The function a macro makes is as large as the call that makes it.
    let made = shapes.occurrences.iter().find(|o| o.symbol.ends_with("/metre().")).unwrap();
    assert_eq!(made.enclosing_range[..3], [5, 0, 7]);
}

#[test]
fn test_each_definition_has_one_symbol_and_each_symbol_one_definition() {
    let _lock = lock_indexer_test();
    let Some((dir, root, ws)) = indexed("ridx_scip_symbols") else { return };
    let output = dir.0.join("out.scip");
    export(&ws, &root, &output).unwrap();
    let index = read(&output);
    let mut defined = BTreeSet::new();
    for d in &index.documents {
        let mut places = BTreeSet::new();
        for o in &d.occurrences {
            assert!(places.insert((o.range.clone(), o.symbol.clone())), "{} has {} twice at {:?}", d.relative_path, o.symbol, o.range);
            if o.symbol_roles == DEFINITION && !o.symbol.starts_with("local ") {
                assert!(defined.insert(o.symbol.clone()), "{} is defined twice", o.symbol);
            }
        }
    }
    let known: BTreeSet<&str> = index.documents.iter().flat_map(|d| &d.symbols).chain(&index.external_symbols).map(|s| s.symbol.as_str()).collect();
    for o in index.documents.iter().flat_map(|d| &d.occurrences).filter(|o| !o.symbol.starts_with("local ")) {
        assert!(known.contains(o.symbol.as_str()), "no information on {}", o.symbol);
        scip::symbol::parse_symbol(&o.symbol).unwrap_or_else(|e| panic!("{}: {e:?}", o.symbol));
    }
}

/// The implementations of a trait and of its method, which readers of the file have no other way to know.
#[test]
fn test_a_type_and_its_methods_are_related_to_the_trait() {
    let _lock = lock_indexer_test();
    let Some((dir, root, ws)) = indexed("ridx_scip_relations") else { return };
    let output = dir.0.join("out.scip");
    export(&ws, &root, &output).unwrap();
    let index = read(&output);
    let short = |s: &str| s.rsplit_once(" my_shapes/").map_or(s, |(_, s)| s).to_string();
    let mut found: Vec<(String, String, bool, bool)> = Vec::new();
    for s in &doc(&index, "shapes/src/lib.rs").symbols {
        found.extend(s.relationships.iter().map(|r| (short(&s.symbol), short(&r.symbol), r.is_implementation, r.is_reference)));
    }
    found.retain(|r| r.1.starts_with("Area#"));
    let expected = [
        ("Side#", "Area#", false),
        ("impl#[Side][Area]area().", "Area#area().", true),
        ("impl#[`alloc::vec::Vec<u32>`][Area]area().", "Area#area().", true),
        ("impl#[u32][Area]area().", "Area#area().", true),
    ];
    assert_eq!(found, expected.map(|(a, b, uses)| (a.to_string(), b.to_string(), true, uses)));
    let vec = index.external_symbols.iter().find(|s| s.symbol.ends_with("/Vec#")).expect("information on Vec");
    assert_eq!(vec.relationships.iter().map(|r| short(&r.symbol)).filter(|r| r == "Area#").count(), 1, "a type of another crate");
    let from = vec.relationships.iter().find(|r| r.symbol.ends_with("/From#")).expect("Vec is From<Side>");
    assert!(index.external_symbols.iter().any(|s| s.symbol == from.symbol), "no information on {}", from.symbol);
    // A trait from another crate: the relation names it, and the file has information on it.
    let side = doc(&index, "shapes/src/lib.rs").symbols.iter().find(|s| s.symbol.ends_with("/Side#")).unwrap();
    let copy = side.relationships.iter().find(|r| r.symbol.ends_with("/Clone#")).expect("Side is Clone");
    assert!(index.external_symbols.iter().any(|s| s.symbol == copy.symbol), "no information on {}", copy.symbol);
}

/// The number of a tuple field is a name as another field has one, also when a macro gets it. Two targets compile the file `data.rs`.
#[test]
fn test_the_fields_of_tuples_have_symbols() {
    const DATA: &str = "pub struct Pair(pub u8, pub u8);
pub enum Data { Msg(u8, u8), Other(u8) }
#[macro_export]
macro_rules! get { ($v:expr, $i:tt) => { $v.$i } }
macro_rules! pick { ($v:expr, $i:tt) => { match $v { Data::Msg { $i: x, .. } => x, _ => 0 } } }
macro_rules! make { ($n:ident) => { pub struct $n(pub u8, pub u16); } }
make!(Made);
pub fn all(p: Pair, d: Data, m: Made) -> u8 {
    let Pair { 0: first, .. } = p;
    first + get!(p, 1) + pick!(d, 1) + m.0
}
";
    const MAIN: &str = "#[path = \"data.rs\"]\nmod other;\nfn main() {\n    let _ = (other::Pair(1, 2).1, tuples::data::Pair(3, 4).0, (5, 6).1);\n}\n";
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_scip_tuples");
    let (root, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&root, "Cargo.toml", "[package]\nname = \"tuples\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&root, "src/lib.rs", "pub mod data;\n");
    write(&root, "src/main.rs", MAIN);
    write(&root, "src/data.rs", DATA);
    let ws = WorkspaceIndex::open(&try_run_indexing(index_opts(&root, &cas, &driver)).expect("index").variant_out_dir).expect("open");
    let output = dir.0.join("out.scip");
    export(&ws, &root, &output).unwrap();
    let index = read(&output);
    let (data, main) = (doc(&index, "src/data.rs"), doc(&index, "src/main.rs"));
    // The symbols at `text` in the first `context`. The file has the module of one of the targets, and its name is left out.
    let names = |document: &Document, source: &str, context: &str, text: &str| -> Vec<String> {
        let start = source.find(context).unwrap() + context.rfind(text).unwrap();
        let found = at(document, source, text, source[..start].matches(text).count());
        found.into_iter().map(|(symbol, role)| format!("{} {role}", symbol.rsplit('/').next().unwrap())).collect()
    };
    for (context, text, expected) in [("Pair { 0", "0", "Pair#0. 0"), ("get!(p, 1", "1", "Pair#1. 0"), ("pick!(d, 1", "1", "Data#Msg#1. 0"), ("m.0", "0", "Made#0. 0")] {
        assert_eq!(names(data, DATA, context, text), [expected], "{context}");
    }
    assert_eq!(names(main, MAIN, "other::Pair(1, 2).1", "1"), ["Pair#1. 0"]);
    assert_eq!(names(main, MAIN, "tuples::data::Pair(3, 4).0", "0"), ["Pair#0. 0"]);
    assert_eq!(names(main, MAIN, "(5, 6).1", "1"), Vec::<String>::new(), "a tuple without a type of its own");

    // Each field once, also one that nothing reads.
    let fields = data.symbols.iter().filter(|s| s.symbol.ends_with('.') && s.display_name.bytes().all(|c| c.is_ascii_digit()));
    let fields: Vec<&str> = fields.filter_map(|s| s.symbol.rsplit('/').next()).collect();
    assert_eq!(fields, ["Data#Msg#0.", "Data#Msg#1.", "Data#Other#0.", "Made#0.", "Made#1.", "Pair#0.", "Pair#1."]);
    let known: BTreeSet<&str> = index.documents.iter().flat_map(|d| &d.symbols).chain(&index.external_symbols).map(|s| s.symbol.as_str()).collect();
    for o in index.documents.iter().flat_map(|d| &d.occurrences).filter(|o| !o.symbol.starts_with("local ")) {
        assert!(known.contains(o.symbol.as_str()), "no information on {}", o.symbol);
        scip::symbol::parse_symbol(&o.symbol).unwrap_or_else(|e| panic!("{}: {e:?}", o.symbol));
    }
}

/// Each use names the field of the type it has, also where types of one name differ only by their place, and where a macro makes them.
#[test]
fn test_the_fields_of_tuples_with_one_name() {
    const SOURCE: &str = "macro_rules! make { ($n:ident) => { pub struct $n(pub u8, pub u8); } }
macro_rules! choice { ($e:ident, $v:ident) => { enum $e { $v(u8) } } }
macro_rules! pass { ($($t:tt)*) => { $($t)* } }
#[cfg(test)]
make!(Built);
#[cfg(not(test))]
make!(Built);
pub fn built(p: Built) -> u8 { p.0 }
pub fn twins() {
    { struct Twin(u8); let _ = Twin(10).0; }
    { struct Twin(u8); let _ = Twin(20).0; }
    { make!(Twin); let _ = Twin(30, 3).1; }
    { make!(Twin); let _ = Twin(40, 4).1; }
    { choice!(E, V); let E::V { 0: _ } = E::V(5); }
    { choice!(E, V); let E::V { 0: _ } = E::V(6); }
    pass! {
        { make!(Twin); let _ = Twin(70, 7).1; }
        { make!(Twin); let _ = Twin(80, 8).1; }
    }
}
";
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_scip_twins");
    let (root, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&root, "Cargo.toml", "[package]\nname = \"twins\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&root, "src/lib.rs", SOURCE);
    let ws = WorkspaceIndex::open(&try_run_indexing(index_opts(&root, &cas, &driver)).expect("index").variant_out_dir).expect("open");
    let output = dir.0.join("out.scip");
    export(&ws, &root, &output).unwrap();
    let index = read(&output);
    let document = doc(&index, "src/lib.rs");
    let symbols = |start: usize, text: &str| -> Vec<String> {
        let found = at(document, SOURCE, text, SOURCE[..start].matches(text).count());
        found.into_iter().map(|(symbol, _)| symbol).collect()
    };
    let mut types = BTreeSet::new();
    for (line, name, number) in [
        ("Twin(u8); let _ = Twin(10).0", "Twin", "0"),
        ("Twin(u8); let _ = Twin(20).0", "Twin", "0"),
        ("Twin); let _ = Twin(30, 3).1", "Twin", "1"),
        ("Twin); let _ = Twin(40, 4).1", "Twin", "1"),
        ("Twin); let _ = Twin(70, 7).1", "Twin", "1"),
        ("Twin); let _ = Twin(80, 8).1", "Twin", "1"),
        ("V); let E::V { 0: _ } = E::V(5", "V", "0"),
        ("V); let E::V { 0: _ } = E::V(6", "V", "0"),
        // One type of the library and one of its tests.
        ("Built) -> u8 { p.0", "Built", "0"),
    ] {
        let start = SOURCE.find(line).unwrap();
        let of = symbols(start, name);
        let fields: Vec<String> = of.iter().map(|of| format!("{of}{number}.")).collect();
        assert_eq!(symbols(start + line.rfind(number).unwrap(), number), fields, "{line}");
        assert!(fields.iter().all(|f| document.symbols.iter().any(|s| s.symbol.ends_with(f.as_str()))), "no information on {fields:?}");
        types.extend(of);
    }
    assert_eq!(types.len(), 10, "{types:?}");
}

/// A file two targets compile, each under a module of another name, has one symbol for an item: the relations of both are its.
#[test]
fn test_relations_of_a_file_two_targets_share() {
    let _lock = lock_indexer_test();
    let Some(driver) = find_driver_binary() else { return };
    let dir = new_test_dir("ridx_scip_shared");
    let (root, cas) = (dir.0.join("ws"), dir.0.join("cas"));
    write(&root, "Cargo.toml", "[package]\nname = \"both\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(&root, "src/lib.rs", "pub mod shared;\n");
    write(&root, "src/main.rs", "#[path = \"shared.rs\"]\nmod other;\nfn main() { other::Area::area(&other::Side); }\n");
    write(&root, "src/shared.rs", "pub struct Side;\npub trait Area { fn area(&self); }\nimpl Area for Side { fn area(&self) {} }\n");
    let ws = WorkspaceIndex::open(&try_run_indexing(index_opts(&root, &cas, &driver)).expect("index").variant_out_dir).expect("open");
    let output = dir.0.join("out.scip");
    export(&ws, &root, &output).unwrap();
    let index = read(&output);
    let symbols = &doc(&index, "src/shared.rs").symbols;
    let related: BTreeMap<&str, usize> = symbols.iter().map(|s| (s.display_name.as_str(), s.relationships.len())).filter(|r| r.1 > 0).collect();
    assert_eq!(related, BTreeMap::from([("Side", 1), ("area", 1)]));
    for r in symbols.iter().flat_map(|s| &s.relationships) {
        assert!(symbols.iter().any(|s| s.symbol == r.symbol), "{} is defined nowhere", r.symbol);
    }
}

/// A crate that does not compile for the target asked for keeps the index of the configuration before, which is no
/// part of a file that says it covers one target.
#[test]
fn test_a_crate_kept_from_another_configuration_is_left_out() {
    let _lock = lock_indexer_test();
    let Some((dir, root, ws)) = indexed("ridx_scip_kept") else { return };
    // Records the shards of `krate`, and of no other crate, as another configuration's.
    let keep = |krate: &str| {
        for (i, reader) in ws.readers().iter().enumerate().filter(|(_, r)| matches!(r.crate_name(), "app" | "my_shapes")) {
            let sidecar = ws.meta_path_at(i).unwrap();
            let mut recorded: serde_json::Value = serde_json::from_slice(&std::fs::read(sidecar).unwrap()).unwrap();
            recorded.as_object_mut().unwrap().remove("kept_from");
            if reader.crate_name() == krate {
                recorded["kept_from"] = "dev-0".into();
            }
            std::fs::write(sidecar, recorded.to_string()).unwrap();
        }
    };
    keep("my_shapes");
    let output = dir.0.join("out.scip");
    assert_eq!(export(&ws, &root, &output).unwrap().other, ["my_shapes"]);
    let index = read(&output);
    assert_eq!(at(doc(&index, "app/src/user.rs"), USER, "double", 1), [("my-shapes 0.3.0 my_shapes/twice!".to_string(), 0)]);
    assert!(index.external_symbols.iter().any(|s| s.symbol.ends_with("/twice!")), "its names are external");

    keep("app");
    // Asked for by a member, whose workspace has the index.
    let ws = crate::cli::scip_cmd::open_existing(&root.join("app")).expect("the workspace's index");
    let done = export(&ws, &root, &output).unwrap();
    assert_eq!(done.other, ["app"]);
    let names: Vec<String> = read(&output).documents.iter().map(|d| d.relative_path.clone()).collect();
    assert_eq!(names, ["shapes/src/lib.rs"]);
}

#[test]
fn test_a_member_is_exported_alone_and_a_changed_file_is_left_out() {
    let _lock = lock_indexer_test();
    let Some((dir, root, ws)) = indexed("ridx_scip_member") else { return };
    let output = dir.0.join("out.scip");
    export(&ws, &root.join("app"), &output).unwrap();
    let index = read(&output);
    let names: Vec<&str> = index.documents.iter().map(|d| d.relative_path.as_str()).collect();
    assert_eq!(names, ["src/lib.rs", "src/user.rs"], "relative to the exported directory");
    assert_eq!(at(doc(&index, "src/user.rs"), USER, "double", 1), [("my-shapes 0.3.0 my_shapes/twice!".to_string(), 0)]);
    assert!(index.external_symbols.iter().any(|s| s.symbol.ends_with("/twice!")), "defined outside");
    let get = at(doc(&index, "src/user.rs"), USER, "get", 0);
    assert_eq!(get, [("my-shapes 0.3.0 my_shapes/HTTP/get().".to_string(), 0)], "a module is one whatever its case, as in its own export");

    write(&root, "app/src/user.rs", &format!("// moved\n{USER}"));
    let done = export(&ws, &root, &output).unwrap();
    assert_eq!(done.changed, ["app/src/user.rs"]);
    assert!(read(&output).documents.iter().all(|d| d.relative_path != "app/src/user.rs"));

    // Nothing to export is an error, and the file written before stays.
    let before = std::fs::read(&output).unwrap();
    std::fs::create_dir_all(root.join("empty")).unwrap();
    assert_eq!(export(&ws, &root.join("empty"), &output).unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(std::fs::read(&output).unwrap(), before);
    let left: Vec<_> = std::fs::read_dir(&dir.0).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().contains(".tmp.")).collect();
    assert!(left.is_empty(), "{left:?}");
}

/// What the hover shows of a symbol, and of a local the type the index has, for tools that read types from the file.
#[test]
fn test_items_and_locals_carry_their_signature() {
    let _lock = lock_indexer_test();
    let Some((dir, root, ws)) = indexed("ridx_scip_signatures") else { return };
    let output = dir.0.join("out.scip");
    export(&ws, &root, &output).unwrap();
    let index = read(&output);
    let (shapes, user) = (doc(&index, "shapes/src/lib.rs"), doc(&index, "app/src/user.rs"));
    let printed = |document: &Document, symbol: &str| {
        let symbols = || document.symbols.iter().map(|s| s.symbol.as_str()).collect::<Vec<_>>();
        let info = document.symbols.iter().find(|s| s.symbol.ends_with(symbol)).unwrap_or_else(|| panic!("no information on {symbol} in {:?}", symbols()));
        assert_eq!(info.signature_documentation.language, "rust", "{symbol}");
        info.signature_documentation.text.clone()
    };
    let local = |text: &str| at(user, USER, text, 0).pop().unwrap_or_else(|| panic!("no occurrence of {text}")).0;
    // The local `name` in the first `context` of USER.
    let local_in = |context: &str, name: &str| {
        let start = USER.find(context).unwrap_or_else(|| panic!("no {context}")) + context.find(name).unwrap_or_else(|| panic!("no {name}"));
        at(user, USER, name, USER[..start].matches(name).count()).pop().unwrap_or_else(|| panic!("no occurrence of {name} in {context}")).0
    };
    assert_eq!(printed(user, " app/user/total()."), "pub fn total(side: Side) -> u32");
    assert_eq!(printed(shapes, " my_shapes/Side#"), "pub struct Side(pub u32)");
    assert_eq!(printed(user, &local("side")), "side: Side");
    assert_eq!(printed(user, &local("sum")), "let sum: u32");
    assert_eq!(printed(user, &local("ж")), "let ж: u32");
    // A type or const parameter has no type of its own in the index.
    assert_eq!(printed(user, &local_in("x: T) -> T", "x")), "x: T");
    for name in ["T: Copy", "N: usize"] {
        let symbol = local_in(name, &name[..1]);
        assert!(user.symbols.iter().filter(|s| s.symbol == symbol).all(|s| s.signature_documentation.text.is_empty()), "{name}");
    }
    // The hover reads the first item on a line, so on a line of two the second has no signature, never the first's.
    assert_eq!(printed(shapes, " my_shapes/first()."), "pub fn first(second: u32) -> u32");
    let second = shapes.symbols.iter().find(|s| s.symbol.ends_with(" my_shapes/second().")).expect("no information on second");
    assert_eq!(second.signature_documentation.text, "", "{second:?}");
    // A visibility with a path, a raw identifier that is a keyword, a static that is mutable.
    assert_eq!(printed(shapes, " my_shapes/wire/Wire#id."), "pub(in crate::wire) id: u32");
    assert_eq!(printed(shapes, " my_shapes/`r#mut`()."), "pub fn r#mut()");
    assert_eq!(printed(shapes, " my_shapes/COUNT."), "pub static mut COUNT: u32 = 0");
    assert_eq!(printed(shapes, " my_shapes/konst()."), "pub const unsafe extern \"C\" fn konst()");
    assert_eq!(printed(shapes, " my_shapes/C#"), "pub struct C");
    // A method of a generic impl has the impl on a line of its own above it.
    assert!(printed(shapes, " my_shapes/Boxed#unwrap().").ends_with("\npub fn unwrap(self) -> [T; N]"));
    // Names that are also words of a declaration.
    assert!(printed(shapes, "]default().").ends_with("fn default() -> Self"));
    assert_eq!(printed(shapes, " my_shapes/union()."), "pub fn union()");
    assert_eq!(printed(shapes, " my_shapes/safe()."), "pub fn safe()");
    assert!(printed(shapes, " my_shapes/scoped().").contains("scoped()"));
    assert!(printed(shapes, " my_shapes/commented().").ends_with("-> u8"));
    assert!(printed(shapes, " my_shapes/raw_abi().").contains("raw_abi()"));
    let n = shapes.symbols.iter().find(|s| s.symbol.ends_with(" my_shapes/N.")).unwrap();
    assert!(n.signature_documentation.text.is_empty(), "{n:?}");
    assert!(printed(shapes, " my_shapes/documented().").contains("documented()"));
    assert_eq!(printed(shapes, " my_shapes/Frames#impl_stack."), "impl_stack: u32");
    // A parameter's name in a function pointer type is not the name of the item.
    let fourth = shapes.symbols.iter().find(|s| s.symbol.ends_with(" my_shapes/fourth().")).expect("no information on fourth");
    assert_eq!(fourth.signature_documentation.text, "", "{fourth:?}");
}
