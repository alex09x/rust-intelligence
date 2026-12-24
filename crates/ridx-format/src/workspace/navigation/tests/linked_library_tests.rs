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
use crate::TargetKind;

/// A program behind a feature names the build of a library that only it has, and one not compiled since the last edits a build
/// of before. No shard is of such a build. What the program uses was taken from the first shard with the name of the library,
/// which can be that of its unit tests.
#[test]
fn test_what_a_program_uses_is_of_the_library_and_not_of_its_tests() {
    let dir = new_test_dir("ridx_linked_library");
    let shard = |unit: &str, krate: &str, fill: &dyn Fn(&mut IndexWriter)| {
        let mut writer = IndexWriter::new(krate, "0.1.0");
        writer.set_unit_key(unit);
        fill(&mut writer);
        writer.write_to(&mut File::create(dir.0.join(format!("{unit}.ridx"))).unwrap()).unwrap();
    };
    let pick = |writer: &mut IndexWriter| {
        writer.add_definition(RawDefinition {
            def_id: 1,
            kind: DefKind::Fn,
            visibility: 0,
            is_macro_expansion: false,
            name: "pick".into(),
            path: "pick".into(),
            signature: None,
            file: "low/src/lib.rs".into(),
            start_line: 3,
            start_col: 8,
            end_line: 3,
            end_col: 12,
        });
    };
    shard("a-tests", "low", &pick);
    shard("b-library", "low", &pick);
    shard("c-program", "ui", &|writer: &mut IndexWriter| {
        writer.add_reference(RawReference {
            file: "ui/src/main.rs".into(),
            start_line: 2,
            start_col: 10,
            end_line: 2,
            end_col: 14,
            target_def_id: None,
            target_path: "low::pick".into(),
            target_file: Some("low/src/lib.rs".into()),
            target_unit: Some("gone".into()),
            target_line: 3,
            target_col: 8,
            kind: DefKind::Fn,
            is_write: false,
            is_macro_expansion: false,
        });
    });
    let mut index = WorkspaceIndex::open(&dir.0).unwrap();
    index.target_kinds = vec![Some(TargetKind::Test), Some(TargetKind::Lib), Some(TargetKind::Bin)];
    for linked in ["b-library", "of before"] {
        index.reader_extern_units[2] = HashMap::from([("low".to_string(), linked.to_string())]);
        index.rebuild_unit_match();
        let found = index.find_definition_at("ui/src/main.rs", 2, 11).unwrap();
        assert_eq!((found.unit_key, found.start_line), (Some("b-library"), 3), "the record of the program names {linked}");
        assert_eq!(index.full_path(&found), "low::pick");
    }
}
