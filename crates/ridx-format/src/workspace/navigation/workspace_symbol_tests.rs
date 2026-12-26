/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Which imports count as workspace symbols: re-exports, decided from the `use` statement's source.

use super::{declared_pub_super, use_is_pub};
use crate::workspace::routing_tests::build_mock_workspace;
use crate::workspace::WorkspaceIndex;
use crate::{DefKind, IndexWriter, RawDefinition};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A shard in `dir` of the crate `name` with `defs`: the name, the path, the kind and the signature of each, one in a line from column `col`.
fn shard(dir: &Path, name: &str, col: u32, defs: &[(&str, &str, DefKind, Option<&str>)]) -> PathBuf {
    shard_of(dir, name, (col, None), defs)
}

/// The same with names of `width` columns: what a macro makes is where the macro is called.
fn shard_of(dir: &Path, name: &str, (col, width): (u32, Option<u32>), defs: &[(&str, &str, DefKind, Option<&str>)]) -> PathBuf {
    let mut writer = IndexWriter::new(name, "0.1.0");
    for (line, (name, path, kind, signature)) in (1..).zip(defs) {
        writer.add_definition(RawDefinition {
            def_id: line,
            kind: *kind,
            visibility: 0,
            is_macro_expansion: false,
            file: "src/lib.rs".into(),
            name: name.to_string(),
            start_line: line,
            start_col: col,
            end_line: line,
            end_col: col + width.unwrap_or(name.len() as u32),
            path: path.to_string(),
            signature: signature.map(str::to_string),
        });
    }
    let path = dir.join(format!("{name}.ridx"));
    writer.write_to(&mut std::fs::File::create(&path).unwrap()).unwrap();
    path
}

fn found(ws: &WorkspaceIndex, query: &str) -> Vec<(String, String)> {
    ws.search_workspace_symbols(query, 128).iter().map(|symbol| (symbol.crate_name.to_string(), symbol.name.to_string())).collect()
}

/// Whether an import is a re-export says the text of its own crate. A dependency's was judged by the first `src/lib.rs` of any crate.
/// It is read when a query comes to the import: the first search read the files of all dependencies (issue #119).
#[test]
fn test_an_import_is_judged_by_the_text_of_its_own_crate() {
    let dir = tempfile::tempdir().unwrap();
    let texts = [("app", "use far::Thing;\n"), ("near", "pub use far::Thing;\n"), ("away", "    use far::Thing;\n")];
    let mut shards = Vec::new();
    for (krate, text) in texts {
        std::fs::create_dir_all(dir.path().join(krate).join("src")).unwrap();
        std::fs::write(dir.path().join(krate).join("src/lib.rs"), text).unwrap();
        let col = text.find("Thing").unwrap() as u32 + 1;
        shards.push((shard(dir.path(), krate, col, &[("Thing", "Thing", DefKind::Use, Some("far::Thing"))]), dir.path().join(krate)));
    }
    let far = shard(dir.path(), "far", 12, &[("Thing", "Thing", DefKind::Struct, None), ("Think", "Think", DefKind::Fn, None)]);
    shards.push((far, dir.path().join("far")));
    let mut ws = build_mock_workspace(shards.iter().map(|(shard, folder)| (shard, Some(folder.clone()), None, HashMap::new())).collect(), dir.path().to_path_buf());
    (1..4).for_each(|unit| ws.reader_is_dependency[unit] = true);
    let of = |krate: &str, name: &str| (krate.to_string(), name.to_string());
    // The one of `app` is private, so nothing of the workspace matches, and the dependencies are searched.
    let expected = [of("near", "Thing"), of("far", "Thing")];
    assert_eq!(found(&ws, "Thing"), expected);
    // The next query finds the same, though the files are gone.
    texts.iter().for_each(|(krate, _)| std::fs::remove_dir_all(dir.path().join(krate)).unwrap());
    assert_eq!(found(&ws, "Thing"), expected);
    // No import has this name.
    assert_eq!(found(&ws, "Think"), [of("far", "Think")]);
}

/// The names of a large workspace are put in order by several threads, each those of some crates. The result is that of one.
#[test]
fn test_the_symbols_of_many_crates_are_in_the_order_of_their_names() {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..60_000).map(|at| format!("{}{at}", ["item_", "Item_", "ITEM_"][at % 3])).collect();
    let shards: Vec<PathBuf> = (0..12)
        .map(|krate| {
            let of_it = names.iter().skip(krate).step_by(12);
            shard(dir.path(), &format!("crate{krate}"), 1, &of_it.map(|name| (name.as_str(), name.as_str(), DefKind::Fn, None)).collect::<Vec<_>>())
        })
        .collect();
    let ws = build_mock_workspace(shards.iter().map(|shard| (shard, None, None, HashMap::new())).collect(), dir.path().to_path_buf());
    let all: Vec<String> = ws.search_workspace_symbols("item_", usize::MAX).iter().map(|symbol| symbol.name.to_string()).collect();
    let mut sorted = names.clone();
    sorted.sort_by_key(|name| name.to_lowercase());
    assert_eq!(all.len(), names.len());
    assert!(all == sorted, "the first that differs: {:?}", all.iter().zip(&sorted).find(|(is, should)| is != should));
}

/// The compiler makes a `static` beside each test, at its attribute.
#[test]
fn test_a_test_is_listed_once() {
    let dir = tempfile::tempdir().unwrap();
    let defs = [("checks", "tests::checks", DefKind::Fn, None), ("checks", "tests::checks", DefKind::Static, None), ("CHECKS", "CHECKS", DefKind::Static, None)];
    let shard = shard_of(dir.path(), "app", (1, Some(16)), &defs);
    let ws = build_mock_workspace(vec![(&shard, None, None, HashMap::new())], dir.path().to_path_buf());
    let kinds = |query: &str| ws.search_workspace_symbols(query, 128).iter().map(|symbol| (symbol.name.to_string(), symbol.kind)).collect::<Vec<_>>();
    assert_eq!(kinds("checks"), [("checks".to_string(), DefKind::Fn), ("CHECKS".to_string(), DefKind::Static)]);
}

/// prod-code, m=28921: `platform` found the crate `rustls_platform_verifier` and not the function `platform`, for types and crates come first.
#[test]
fn test_what_is_called_as_the_query_comes_first() {
    let dir = tempfile::tempdir().unwrap();
    let app = [
        ("Platform", "cluster::Platform", DefKind::Struct, None),
        ("platform", "cluster::platform", DefKind::Fn, None),
        ("platform", "cluster::Node::platform", DefKind::AssocFn, None),
        ("platforms", "platforms", DefKind::Fn, None),
        ("PlatformInfo", "PlatformInfo", DefKind::Struct, None),
        ("inner_step", "cluster::Node::platform::inner_step", DefKind::Fn, None),
        ("Same", "a::Same", DefKind::Fn, None),
        ("Same", "b::Same", DefKind::Const, None),
        ("Same", "c::Same", DefKind::Struct, None),
        ("Same", "d::Same", DefKind::Enum, None),
        ("ASame", "ASame", DefKind::Struct, None),
        ("r#type", "r#type", DefKind::Mod, None),
    ];
    let new: Vec<(String, String, DefKind)> =
        (0..200).map(|at| if at % 2 == 0 { ("new".into(), format!("Of{at}::new"), DefKind::AssocFn) } else { (format!("New{at}"), format!("New{at}"), DefKind::Struct) }).collect();
    let new: Vec<_> = new.iter().map(|(name, path, kind)| (name.as_str(), path.as_str(), *kind, None)).collect();
    let shards =
        [shard(dir.path(), "app", 1, &app), shard(dir.path(), "made", 1, &new), shard(dir.path(), "rustls_platform_verifier", 1, &[("verify", "verify", DefKind::Fn, None)])];
    let mut ws = build_mock_workspace(shards.iter().map(|shard| (shard, None, None, HashMap::new())).collect(), dir.path().to_path_buf());
    ws.reader_is_dependency[2] = true;
    let names = |query: &str| found(&ws, query).into_iter().map(|(_, name)| name).collect::<Vec<_>>();
    assert_eq!(names("platform"), ["platform", "platform", "Platform", "PlatformInfo", "rustls_platform_verifier"]);
    assert_eq!(names("Platform"), ["Platform", "PlatformInfo"]);
    assert_eq!(names("platfor"), ["Platform", "PlatformInfo", "rustls_platform_verifier"]);
    // One in the body of a method is found by its whole name only, as rust-analyzer leaves it out.
    assert_eq!((names("inner_step"), names("inner_ste")), (vec!["inner_step".to_string()], vec![]));
    // Both kinds have a place where there are more than fit.
    let new = names("new");
    assert_eq!((new.len(), new.iter().filter(|name| *name == "new").count(), new[64].as_str()), (128, 64, "New1"));
    let paths = |query: &str, limit: usize| ws.search_workspace_symbols(query, limit).iter().map(|symbol| symbol.path.to_string()).collect::<Vec<_>>();
    assert_eq!((names("platform")[0].as_str(), paths("platform", 1).len(), paths("platform", 1)[0].ends_with("::platform")), ("platform", 1, true));
    // A type that is called so is one of both kinds, and takes one place.
    assert_eq!(paths("Same", 5), ["c::Same", "d::Same", "a::Same", "b::Same", "ASame"]);
    assert_eq!(paths("Same", 3), ["c::Same", "d::Same", "ASame"]);
    assert_eq!(paths("Same", 1), ["c::Same"]);
    assert_eq!([paths("type", 9), paths("r#type", 9)], [["r#type"]; 2]);
}

/// prod-code, m=23269: in a crate depending on rapidfire, `rapidfire::mpsc::bounded` and `mpsc::bounded` came back
/// empty while `bounded` found it, and `Receiver::recv_many` could not match `mpsc::Receiver::<T>::recv_many`.
#[test]
fn test_a_path_query_finds_a_dependencys_item_by_its_crate_and_type() {
    let dir = std::env::temp_dir().join(format!("ridx_wsym_paths_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let shard = |crate_name: &str, defs: &[(&str, &str, DefKind)]| {
        let mut w = IndexWriter::new(crate_name, "0.1.0");
        for (i, (name, path, kind)) in defs.iter().enumerate() {
            let line = i as u32 + 1;
            w.add_definition(RawDefinition {
                def_id: i as u32 + 1,
                kind: *kind,
                visibility: 0,
                is_macro_expansion: false,
                file: "src/lib.rs".into(),
                name: name.to_string(),
                start_line: line,
                start_col: 1,
                end_line: line,
                end_col: 2,
                path: path.to_string(),
                signature: None,
            });
        }
        let p = dir.join(format!("{crate_name}.ridx"));
        w.write_to(&mut std::fs::File::create(&p).unwrap()).unwrap();
        p
    };
    let app = shard("app", &[("main", "main", DefKind::Fn), ("r#type", "shapes::r#type", DefKind::Mod), ("cut", "shapes::r#type::cut", DefKind::Fn), ("gen", "gen", DefKind::Fn)]);
    let dep = shard("rapidfire", &[("bounded", "mpsc::bounded", DefKind::Fn), ("recv_many", "mpsc::Receiver::<T>::recv_many", DefKind::AssocFn)]);
    let mut ws = build_mock_workspace(vec![(&app, None, None, HashMap::new()), (&dep, None, None, HashMap::new())], dir.clone());
    ws.reader_is_dependency[1] = true;
    for q in ["rapidfire::mpsc::bounded", "mpsc::bounded"] {
        let found: Vec<&str> = ws.search_workspace_symbols(q, 128).iter().map(|s| s.path).collect();
        assert_eq!(found, ["mpsc::bounded"], "{q}");
    }
    for q in ["Receiver::recv_many", "rapidfire::mpsc::Receiver::<T>::recv_many", "mpsc::Receiver::<T>::recv_many", "Receiver::recv_many::<a::Key>"] {
        let found: Vec<&str> = ws.search_workspace_symbols(q, 128).iter().map(|s| s.name).collect();
        assert_eq!(found, ["recv_many"], "{q}");
    }
    assert!(ws.search_workspace_symbols("app::main", 128).iter().any(|s| s.name == "main"), "a local path still matches first");
    for (q, path) in [
        ("type", "shapes::r#type"),
        ("r#type", "shapes::r#type"),
        ("shapes::type", "shapes::r#type"),
        ("type::cut", "shapes::r#type::cut"),
        ("app::shapes::r#type::cut", "shapes::r#type::cut"),
        ("r#gen", "gen"),
        ("app::r#gen", "gen"),
    ] {
        assert_eq!(ws.search_workspace_symbols(q, 128).first().map(|s| s.path), Some(path), "{q}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_a_child_items_pub_super_is_read_from_its_declaration() {
    let src = "mod state {\n    pub(super) struct Version(usize);\n    pub(crate) struct Other;\n    struct Hidden;\n}\n";
    assert!(declared_pub_super(src, 2, 23), "pub(super) item");
    assert!(!declared_pub_super(src, 3, 23), "pub(crate) item keeps the private import implicit");
    assert!(!declared_pub_super(src, 4, 12), "private item");
}

#[test]
fn test_use_is_pub_reads_the_statement_visibility() {
    let src = "use std::fmt::Display;\npub use crate::a::B;\npub(crate) use self::c::D;\nfn f() {}\nuse x::{\n    y::{Z},\n    W,\n};\npub use q::{\n    R,\n};\n";
    assert!(!use_is_pub(src, 1, 15), "private import");
    assert!(use_is_pub(src, 2, 19), "pub re-export");
    assert!(use_is_pub(src, 3, 25), "pub(crate) re-export");
    assert!(!use_is_pub(src, 6, 9), "nested group of a private import");
    assert!(!use_is_pub(src, 7, 5), "after a nested group, still private");
    assert!(use_is_pub(src, 10, 5), "multi-line pub group");
}
