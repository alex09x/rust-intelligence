/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! References to an item whose path is qualified (`<Type as Trait>::name`) include the uses in a
//! crate that spells the path with the defining crate in front.

use super::sibling_tests::create_test_workspace;
use super::*;
use crate::format::DefKind;
use crate::writer::{IndexWriter, RawDefinition, RawReference};
use std::fs::File;
use std::path::{Path, PathBuf};

fn def(line: u32, kind: DefKind, path: &str) -> RawDefinition {
    RawDefinition {
        def_id: line,
        kind,
        visibility: 0,
        is_macro_expansion: false,
        name: path.rsplit("::").next().unwrap_or(path).to_string(),
        path: path.to_string(),
        signature: None,
        file: "src/stats.rs".to_string(),
        start_line: line,
        start_col: 10,
        end_line: line,
        end_col: 15,
    }
}

/// Shard `name` of unit `unit_<name>`: the definition of `path` among the items of crate `a`, or a reference to `path` in
/// crate `b`.
fn write_shard(dir: &Path, name: &str, path: &str) -> PathBuf {
    let file = dir.join(format!("{name}.ridx"));
    let mut w = IndexWriter::new(name, "0.1.0");
    w.set_unit_key(format!("unit_{name}"));
    if name == "a" {
        for (line, kind, path) in [(1, DefKind::Mod, "stats"), (2, DefKind::Struct, "stats::Stats"), (3, DefKind::Trait, "stats::Sink"), (12, DefKind::AssocFn, path)] {
            w.add_definition(def(line, kind, path));
        }
    } else {
        w.add_reference(RawReference {
            file: "src/search.rs".to_string(),
            start_line: 5,
            start_col: 9,
            end_line: 5,
            end_col: 14,
            target_def_id: None,
            target_path: path.to_string(),
            target_file: Some("src/stats.rs".to_string()),
            target_unit: Some("unit_a".to_string()),
            target_line: 12,
            target_col: 10,
            kind: DefKind::AssocFn,
            is_write: false,
            is_macro_expansion: false,
        });
    }
    w.write_to(&mut File::create(&file).unwrap()).unwrap();
    file
}

/// The files that use `path` of crate `a` where crate `b`, depending on it, names it `spelled`.
fn files(path: &str, spelled: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let infos = [("a", path), ("b", spelled)].map(|(n, p)| (write_shard(dir.path(), n, p), Some(root.join(n)), Some(format!("unit_{n}"))));
    let mut ws = create_test_workspace(infos.iter().map(|(p, r, u)| (p.as_path(), r.clone(), u.clone(), Some(TargetKind::Lib), false)).collect(), root.clone());
    ws.reader_dependencies[1] = vec!["unit_a".to_string()];
    ws.find_references_for_unit(path, Some("unit_a")).iter().map(|r| r.file.to_string()).collect()
}

#[test]
fn a_use_in_another_crate_has_the_defining_crate_in_front_of_its_types_and_traits() {
    for (path, spelled) in [
        ("<stats::Stats as core::clone::Clone>::clone", "<a::stats::Stats as core::clone::Clone>::clone"),
        ("<u8 as stats::Sink>::write", "<u8 as a::stats::Sink>::write"),
        ("<stats::Stats as stats::Sink>::write", "<a::stats::Stats as a::stats::Sink>::write"),
        ("stats::<impl stats::Sink for alloc::vec::Vec<stats::Stats>>::write", "a::stats::<impl a::stats::Sink for alloc::vec::Vec<a::stats::Stats>>::write"),
    ] {
        assert_eq!(files(path, spelled), ["src/search.rs"], "{path}");
    }
}

#[test]
fn a_use_of_another_item_spelled_that_way_is_not_found() {
    assert!(files("<stats::Stats as core::clone::Clone>::clone", "<a::stats::Other as core::clone::Clone>::clone").is_empty());
}
