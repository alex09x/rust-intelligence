/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Path resolution and JSON results for `refs`.

use crate::cli::refs_query::reference_json;
use ridx_format::{DefKind, Span, WorkspaceReference};
use std::path::Path;

fn reference(is_macro_expansion: bool) -> WorkspaceReference<'static> {
    WorkspaceReference {
        crate_name: "test_crate",
        file: "src/main.rs",
        span: Span::new(0, 20, 5, 20, 12),
        kind: DefKind::Fn,
        is_write: false,
        is_macro_expansion,
        written: ridx_format::Written::Unknown,
        source_root: Some(Path::new("/ws/test_crate")),
        unit_key: None,
    }
}

// Unix: the fixture's paths are Unix absolute paths (`/ws/...`), not absolute on Windows.
#[cfg(unix)]
#[test]
fn test_reference_json_carries_span_file_and_macro_expansion_flag() {
    let plain = reference_json(&reference(false));
    assert_eq!(plain["crate"], "test_crate");
    assert_eq!(plain["file"], "/ws/test_crate/src/main.rs");
    assert_eq!((plain["start_line"].as_u64(), plain["start_col"].as_u64()), (Some(20), Some(5)));
    assert_eq!((plain["end_line"].as_u64(), plain["end_col"].as_u64()), (Some(20), Some(12)));
    assert_eq!(plain["kind"], "Fn");
    assert_eq!(plain["is_write"], false);
    assert_eq!(plain["is_macro_expansion"], false);

    let expanded = reference_json(&reference(true));
    assert_eq!(expanded["is_macro_expansion"], true);
    assert_eq!(expanded.as_object().unwrap().len(), 9);
}

#[test]
fn generic_method_paths_select_the_method_and_reject_ambiguous_suffixes() {
    use crate::cli::refs_query::refs_by_path;
    use ridx_format::{IndexWriter, RawDefinition, RawReference, WorkspaceIndex};

    let dir = super::common::new_test_dir("refs_generic_impl");
    let mut writer = IndexWriter::new("printer", "0.1.0");
    for (id, kind, path) in [
        (1, DefKind::Field, "counter::Writer::count"),
        (2, DefKind::AssocFn, "counter::Writer::<W>::count"),
        (3, DefKind::AssocFn, "<counter::Writer<W> as color::Color>::supports_color"),
        (4, DefKind::AssocFn, "a::Buffer::<T>::len"),
        (5, DefKind::AssocFn, "b::Buffer::<T>::len"),
        (6, DefKind::AssocFn, "counter::OtherWriter::<T>::count"),
    ] {
        let name = path.rsplit("::").next().unwrap();
        let end_col = 1 + name.len() as u32;
        writer.add_definition(RawDefinition {
            def_id: id,
            kind,
            visibility: 0,
            is_macro_expansion: false,
            name: name.into(),
            path: path.into(),
            signature: None,
            file: "src/lib.rs".into(),
            start_line: id,
            start_col: 1,
            end_line: id,
            end_col,
        });
        writer.add_reference(RawReference {
            file: "src/lib.rs".into(),
            start_line: id + 10,
            start_col: 1,
            end_line: id + 10,
            end_col,
            target_def_id: Some(id),
            target_path: path.into(),
            target_unit: None,
            target_file: Some("src/lib.rs".into()),
            target_line: id,
            target_col: 1,
            kind,
            is_write: false,
            is_macro_expansion: false,
        });
    }
    writer.write_to(&mut std::fs::File::create(dir.0.join("printer.ridx")).unwrap()).unwrap();
    let ws = WorkspaceIndex::open(&dir.0).unwrap();
    for (path, line) in [
        ("Writer::count", 12),
        ("counter::Writer::count", 12),
        ("printer::counter::Writer::count", 12),
        ("counter::Writer::<W>::count", 12),
        ("Writer::supports_color", 13),
        ("a::Buffer::len", 14),
    ] {
        let refs = refs_by_path(&ws, path).unwrap();
        assert_eq!(refs.iter().map(|r| r.span.start_line()).collect::<Vec<_>>(), [line], "{path}");
    }
    assert!(matches!(refs_by_path(&ws, "Buffer::len"), Err(locations) if locations.len() == 2));
}
