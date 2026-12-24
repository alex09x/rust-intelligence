/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::writer::IndexWriter;
use std::fs::File;
use tempfile::TempDir;

/// The name, the version and the unit of a crate, and the libraries it names with their units.
type Crate<'a> = (&'a str, &'a str, &'a str, &'a [(&'a str, &'a str)]);

fn index(crates: &[Crate]) -> (TempDir, WorkspaceIndex) {
    let temp = TempDir::new().unwrap();
    for (name, version, unit, _) in crates {
        let mut writer = IndexWriter::new(*name, *version);
        writer.set_unit_key(*unit);
        writer.write_to(&mut File::create(temp.path().join(format!("{unit}.ridx"))).unwrap()).unwrap();
    }
    let mut index = WorkspaceIndex::open(temp.path()).unwrap();
    for (_, _, unit, externs) in crates {
        let at = at(&index, unit);
        index.reader_extern_units[at] = externs.iter().map(|(name, unit)| (name.to_string(), unit.to_string())).collect();
    }
    index.rebuild_unit_match();
    (temp, index)
}

fn at(index: &WorkspaceIndex, unit: &str) -> usize {
    index.readers.iter().position(|reader| reader.unit_key() == unit).unwrap()
}

/// Whether the unit `from` reaches the unit `to`, asked in both ways.
fn reaches(index: &WorkspaceIndex, from: &str, to: &str) -> bool {
    let (from, to) = ([at(index, from)], at(index, to));
    let is_reached = index.is_reader_in_dep_graph(&from, to);
    assert_eq!(index.walks_to(&from, to), is_reached);
    is_reached
}

#[test]
fn test_a_crate_is_reached_through_any_number_of_others() {
    let names: Vec<(String, String)> = (0..70).map(|i| (format!("c{i}"), format!("u{i}"))).collect();
    let externs: Vec<Vec<(&str, &str)>> = (0..70).map(|i| names.get(i + 1).map(|(name, unit)| (name.as_str(), unit.as_str())).into_iter().collect()).collect();
    let crates: Vec<_> = names.iter().zip(&externs).map(|((name, unit), externs)| (name.as_str(), "0.1.0", unit.as_str(), externs.as_slice())).collect();
    let (_temp, index) = index(&crates);
    assert!(reaches(&index, "u0", "u1") && reaches(&index, "u0", "u7") && reaches(&index, "u0", "u69") && reaches(&index, "u63", "u64"));
    assert!(!reaches(&index, "u1", "u0") && !reaches(&index, "u69", "u68"));
}

#[test]
fn test_a_crate_compiled_again_is_reached_by_its_name() {
    let (_temp, one) = index(&[
        ("app", "0.1.0", "app1", &[("mid", "mid1"), ("mid-0f", "mid1")]),
        ("mid", "0.1.0", "mid1", &[("low", "low1"), ("low-0a", "low1")]),
        ("tool", "0.1.0", "tool1", &[("renamed", "low1"), ("low-0a", "low1")]),
        ("other", "0.1.0", "other1", &[("renamed", "low1")]),
        ("low", "0.1.0", "low2", &[]),
    ]);
    assert!(reaches(&one, "mid1", "low2") && reaches(&one, "app1", "low2") && reaches(&one, "tool1", "low2"));
    assert!(!reaches(&one, "other1", "low2"), "nothing tells which crate it is");

    let (_temp, two) = index(&[("mid", "0.1.0", "mid1", &[("low", "low1")]), ("low", "0.1.0", "low2", &[]), ("low", "0.2.0", "low3", &[])]);
    assert!(!reaches(&two, "mid1", "low2") && !reaches(&two, "mid1", "low3"), "nothing tells which of the two it is");
}

/// The tests of a crate have its name too, and use crates that the library does not.
#[test]
fn test_a_crate_compiled_again_is_reached_as_a_library() {
    let (_temp, mut index) = index(&[
        ("app", "0.1.0", "app1", &[("renamed", "low1"), ("low-0a", "low1")]),
        ("low", "0.1.0", "low2", &[("deep", "deep1")]),
        ("low", "0.1.0", "low-tests", &[("deep", "deep1"), ("checks", "checks1")]),
        ("deep", "0.1.0", "deep1", &[]),
        ("checks", "0.1.0", "checks1", &[]),
        ("renamed", "0.1.0", "renamed1", &[]),
    ]);
    let tests = at(&index, "low-tests");
    index.target_kinds = (0..index.readers.len()).map(|at| Some(if at == tests { TargetKind::Test } else { TargetKind::Lib })).collect();
    index.rebuild_unit_match();
    assert!(reaches(&index, "app1", "low2") && reaches(&index, "app1", "deep1") && reaches(&index, "low-tests", "checks1"));
    assert!(!reaches(&index, "app1", "low-tests") && !reaches(&index, "app1", "checks1"));
    assert!(!reaches(&index, "app1", "renamed1"), "the name `app` gives `low`, and that of another crate");
}

#[test]
fn test_crates_that_reach_each_other() {
    let (_temp, index) = index(&[
        ("a", "0.1.0", "a1", &[("b", "b1")]),
        ("b", "0.1.0", "b1", &[("c", "c1")]),
        ("c", "0.1.0", "c1", &[("a", "a1"), ("d", "d1")]),
        ("d", "0.1.0", "d1", &[]),
        ("e", "0.1.0", "e1", &[("c", "c1")]),
    ]);
    for from in ["a1", "b1", "c1", "e1"] {
        assert!(["a1", "b1", "c1", "d1"].iter().all(|to| reaches(&index, from, to)), "{from}");
    }
    assert!(!reaches(&index, "d1", "a1") && !reaches(&index, "a1", "e1"));
}
