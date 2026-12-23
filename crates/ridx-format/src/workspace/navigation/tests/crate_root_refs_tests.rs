/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::TargetKind;

fn crate_root_ref(file: &str, line: u32) -> RawReference {
    RawReference {
        file: file.to_string(),
        start_line: line,
        start_col: 5,
        end_line: line,
        end_col: 7,
        target_def_id: None,
        target_path: "tt".to_string(),
        target_unit: Some("tt-unit".to_string()),
        target_file: Some("crates/tt/src/lib.rs".to_string()),
        target_line: 1,
        target_col: 1,
        kind: DefKind::Mod,
        is_write: false,
        is_macro_expansion: false,
    }
}

#[test]
fn test_a_crate_root_is_referenced_by_its_name_in_consumers() {
    let test_dir = new_test_dir("ridx_crate_root_refs");

    let mut tt = IndexWriter::new("tt", "0.1.0");
    tt.set_unit_key("tt-unit");
    tt.add_definition(RawDefinition {
        def_id: 0,
        kind: DefKind::Mod,
        visibility: 1,
        is_macro_expansion: false,
        name: "tt".to_string(),
        path: "tt".to_string(),
        signature: None,
        file: "crates/tt/src/lib.rs".to_string(),
        start_line: 1,
        start_col: 1,
        end_line: 40,
        end_col: 2,
    });
    let mut f = File::create(test_dir.0.join("tt.ridx")).unwrap();
    tt.write_to(&mut f).unwrap();

    let mut mbe = IndexWriter::new("mbe", "0.1.0");
    mbe.set_unit_key("mbe-unit");
    mbe.add_reference(crate_root_ref("crates/mbe/src/lib.rs", 27));
    mbe.add_reference(crate_root_ref("crates/mbe/src/lib.rs", 155));
    let mut f = File::create(test_dir.0.join("mbe.ridx")).unwrap();
    mbe.write_to(&mut f).unwrap();

    let ws = WorkspaceIndex::open(&test_dir.0).unwrap();
    let refs = ws.find_references_at("crates/tt/src/lib.rs", 1, 1).expect("references of the crate root");
    let mut lines: Vec<(&str, u32)> = refs.references.iter().map(|r| (r.file, r.span.start_line())).collect();
    lines.sort();
    assert_eq!(lines, vec![("crates/mbe/src/lib.rs", 27), ("crates/mbe/src/lib.rs", 155)], "every `tt::` in the consumer");
}

/// The library `tt`, its unit tests, the program `tt` beside it, and `mbe`, which uses the library: the shards of three
/// crates that have the name `tt`, each with its root at the empty path.
fn a_library_and_a_program_of_one_name() -> (TestDir, WorkspaceIndex) {
    let dir = new_test_dir("ridx_crate_roots_of_one_name");
    // Uses of a root: the file and line, the name that stands there and the file of the root.
    let shard = |file: &str, krate: &str, unit: &str, root: &str, uses: &[(&str, u32, &str, &str)]| {
        let mut writer = IndexWriter::new(krate, "0.1.0");
        writer.set_unit_key(unit);
        writer.add_definition(RawDefinition {
            def_id: 0,
            kind: DefKind::Mod,
            visibility: 1,
            is_macro_expansion: false,
            name: String::new(),
            path: String::new(),
            signature: None,
            file: root.to_string(),
            start_line: 1,
            start_col: 1,
            end_line: 40,
            end_col: 2,
        });
        for &(file, line, name, of) in uses {
            let own = name == "crate";
            writer.add_reference(RawReference {
                end_col: 5 + name.len() as u32,
                target_path: if own { String::new() } else { name.to_string() },
                target_unit: (!own).then(|| "a-lib".to_string()),
                target_file: Some(of.to_string()),
                ..crate_root_ref(file, line)
            });
        }
        writer.write_to(&mut File::create(dir.0.join(file)).unwrap()).unwrap();
    };
    let (lib, bin) = ("src/lib.rs", "src/main.rs");
    shard("a.ridx", "tt", "a-lib", lib, &[("src/map.rs", 3, "crate", lib)]);
    shard("b.ridx", "tt", "b-tests", lib, &[("src/map.rs", 3, "crate", lib), ("src/map_tests.rs", 2, "crate", lib)]);
    shard("c.ridx", "tt", "c-bin", bin, &[(bin, 2, "tt", lib), (bin, 5, "crate", bin)]);
    shard("d.ridx", "mbe", "d-mbe", "mbe/src/lib.rs", &[("mbe/src/lib.rs", 27, "tt", lib)]);
    let mut ws = WorkspaceIndex::open(&dir.0).unwrap();
    ws.target_kinds = [TargetKind::Lib, TargetKind::Test, TargetKind::Bin, TargetKind::Lib].map(Some).to_vec();
    ws.source_roots = vec![Some(dir.0.clone()); 4];
    (dir, ws)
}

#[test]
fn the_uses_of_a_library_are_told_from_its_tests_too_and_apart_from_those_of_the_program() {
    let (_dir, ws) = a_library_and_a_program_of_one_name();
    let of_library = [("mbe/src/lib.rs", 27), ("src/main.rs", 2), ("src/map.rs", 3), ("src/map_tests.rs", 2)];
    // `map_tests.rs` is compiled for the tests of the library only.
    for (file, line, expected) in
        [("src/map.rs", 3, &of_library[..]), ("src/map_tests.rs", 2, &of_library), ("src/main.rs", 2, &of_library), ("src/main.rs", 5, &[("src/main.rs", 5)])]
    {
        let found = ws.find_references_at(file, line, 6).expect("a use of the root");
        let places: std::collections::BTreeSet<_> = found.references.iter().map(|r| (r.file, r.span.start_line())).collect();
        assert_eq!(Vec::from_iter(places), expected, "asked at {file}:{line}");

        let root = ws.find_definition_at(file, line, 6).expect("the root");
        let count = ws.direct_blast_radius(&root);
        let files = std::collections::BTreeSet::from_iter(expected.iter().map(|(file, _)| file)).len();
        let crates = if files > 1 { 2 } else { 1 };
        assert_eq!(count, DirectBlastRadius { direct_refs: expected.len(), files, crates }, "asked at {file}:{line}");
    }
}
