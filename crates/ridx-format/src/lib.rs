/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! # ridx-format
//!
//! Compact, zero-copy binary index format and reader/writer for Rust Intelligence.
//!
//! Provides ultra-low latency (<50 µs) code navigation (go to definition, find references,
//! hover/type-at) using memory-mapped `.ridx` files without persistent background daemon RSS.

pub mod audit;
pub mod driver_hash;
pub mod format;
pub mod format_string;
pub mod item_path;
pub mod kept;
pub mod large_unit;
pub(crate) mod paths;
pub mod raw_names;
pub mod reader;
pub mod relocate;
pub mod source_caches;
pub mod ty_arena;
pub mod workspace;
pub mod writer;

pub use format::*;
pub use kept::{added_env, describe_env, env_name, GIVEN_ENV, KEEP_BUILD_ENV, KEEP_DIR_ENV, KEEP_DIR_NAME, KEEP_RUN_ENV};
pub use paths::{canonicalize_best_effort, canonicalize_cached, normalize_path, without_verbatim_prefix};
pub use reader::{IndexReader, MacroDefView, ResolvedDefinition};
pub use source_caches::{in_source_cache, source_caches};
pub use ty_arena::{
    AssocBindingIter, AssocBindingView, AssocTyIter, AssocTyView, DefTyView, FieldIter, FieldView, FnSigView, GenericArgIter, GenericArgView, GenericParamIter, GenericParamView,
    ImplIter, ImplView, LangItemIter, LangItemView, RawAssocTy, RawDefTy, RawField, RawFnSig, RawGenericArg, RawGenericParam, RawImpl, RawLangItem, RawTy, RawTyBound, RawTyDef,
    RawUse, RawWherePred, TyArenaView, TyBoundIter, TyBoundView, TyDefView, TyInterner, TyKindView, TyListIter, U32ListIter, UseIter, UseView, WherePredIter, WherePredView,
};
pub use workspace::*;
pub use writer::{IndexWriter, PlaceInMacro, RawDefinition, RawMacroDef, RawNote, RawReference, RawType};

/// `=1` in the driver's environment: no build script or procedural macro is executed while indexing (prod-code,
/// m=20739).
pub const NO_BUILD_ENV: &str = "RIDX_NO_BUILD_SCRIPTS";
/// The start of the name of the Cargo target directory of an index built so: the procedural macros the driver loads
/// then are only stubs built under it.
pub const NO_BUILD_DIR_PREFIX: &str = "nobuild-";
/// In the driver's environment: the names, separated by commas, of the variables to record as set by Cargo besides its
/// own. A Cargo run names those of the `[env]` table of Cargo's configuration, a compile without Cargo those it got from
/// the unit's record.
pub const UNIT_ENV: &str = "RIDX_UNIT_ENV";

/// Whether the variable `name` steers a run of ridx (`RIDX_OUT_DIR`, `RIDX_BUFFERS`), and is none of a unit's. The build
/// scripts of ridx's own crates set `RIDX_BUILD_*` for them to read.
pub fn is_run_variable(name: &str) -> bool {
    name.starts_with("RIDX_") && !name.starts_with("RIDX_BUILD_")
}

/// In the driver's environment: the directory where it leaves a note of each crate that did not compile. A run of the builder
/// asks for them.
pub const FAILED_ENV: &str = "RIDX_FAILED_DIR";
/// `=1` in the driver's environment: of a workspace crate only the record is written, in [`EXTRA_DIR`].
pub const RECORD_ONLY_ENV: &str = "RIDX_RECORD_ONLY";
/// The directory of an index with the records of the libraries that are not in it: a target behind features has a library
/// compiled with them, and the index has the one without.
pub const EXTRA_DIR: &str = ".extra";
/// The directory of an index with the records of the units that a run of the builder compiles again. Their indexes stay where
/// they are.
pub const STALE_DIR: &str = ".stale";

/// The start of the name of the source the driver compiles in place of a dependency that did not compile
/// (`ridx-stand-in-<crate><extra-filename>.rs`, next to the crate's outputs in the Cargo target directory).
pub const STAND_IN_PREFIX: &str = "ridx-stand-in-";

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn test_roundtrip_basic() {
        let mut writer = IndexWriter::new("test_crate", "0.1.0");

        // Add definitions
        writer.add_definition(RawDefinition {
            def_id: 100,
            kind: DefKind::Fn,
            visibility: 0,
            is_macro_expansion: false,
            name: "calculate".to_string(),
            path: "test_crate::math::calculate".to_string(),
            signature: Some("fn(i32, i32) -> i32".to_string()),
            file: "src/math.rs".to_string(),
            start_line: 10,
            start_col: 1,
            end_line: 10,
            end_col: 30,
        });

        writer.add_definition(RawDefinition {
            def_id: 101,
            kind: DefKind::Struct,
            visibility: 0,
            is_macro_expansion: false,
            name: "Calculator".to_string(),
            path: "test_crate::math::Calculator".to_string(),
            signature: None,
            file: "src/math.rs".to_string(),
            start_line: 5,
            start_col: 1,
            end_line: 8,
            end_col: 2,
        });

        // Add reference (calling calculate from main.rs)
        writer.add_reference(RawReference {
            file: "src/main.rs".to_string(),
            start_line: 15,
            start_col: 18,
            end_line: 15,
            end_col: 27,
            target_def_id: Some(100),
            target_path: "test_crate::math::calculate".to_string(),
            target_unit: None,
            target_file: Some("src/math.rs".to_string()),
            target_line: 10,
            target_col: 1,
            kind: DefKind::Fn,
            is_write: false,
            is_macro_expansion: false,
        });

        // Add expression types (outer and inner)
        writer.add_type(RawType { file: "src/main.rs".to_string(), start_line: 15, start_col: 18, end_line: 15, end_col: 35, type_name: "i32".to_string() });

        writer.add_type(RawType {
            file: "src/main.rs".to_string(),
            start_line: 15,
            start_col: 5,
            end_line: 15,
            end_col: 36,
            type_name: "std::result::Result<i32, String>".to_string(),
        });

        let mut buffer = Cursor::new(Vec::new());
        writer.write_to(&mut buffer).expect("write failed");
        let bytes = buffer.into_inner();

        let reader = IndexReader::from_buffer(&bytes).expect("reader parse failed");
        assert_eq!(reader.crate_name(), "test_crate");
        assert_eq!(reader.crate_version(), "0.1.0");

        // Verify definitions lookup by path
        let def = reader.find_definition_by_path("test_crate::math::calculate").expect("def not found");
        assert_eq!(reader.get_str(def.name_offset), "calculate");
        assert_eq!(reader.get_str(def.sig_offset), "fn(i32, i32) -> i32");

        // Verify go-to-definition at reference site
        let target = reader.find_definition_at("src/main.rs", 15, 20).expect("ref definition not found");
        assert_eq!(target.name, "calculate");
        assert_eq!(target.path, "test_crate::math::calculate");
        assert_eq!(target.file, "src/math.rs");
        assert_eq!(target.start_line, 10);
        assert_eq!(target.signature, Some("fn(i32, i32) -> i32"));

        // Verify find_references
        let refs = reader.find_references("test_crate::math::calculate");
        assert_eq!(refs.len(), 1);
        assert_eq!(reader.get_file(refs[0].span.file_id), "src/main.rs");
        assert_eq!(refs[0].span.start_line, 15);

        // Verify type_at selects innermost type
        let ty_inner = reader.type_at("src/main.rs", 15, 22).expect("type not found");
        assert_eq!(ty_inner, "i32");

        let ty_outer = reader.type_at("src/main.rs", 15, 10).expect("type not found");
        assert_eq!(ty_outer, "std::result::Result<i32, String>");
    }

    #[test]
    fn test_string_deduplication() {
        let mut writer = IndexWriter::new("dedup_crate", "0.1.0");
        let off1 = writer.intern_string("std::option::Option<T>");
        let off2 = writer.intern_string("std::option::Option<T>");
        let off3 = writer.intern_string("std::option::Option<T>");
        assert_eq!(off1, off2);
        assert_eq!(off2, off3);
    }

    #[test]
    fn test_structural_validation_guards() {
        // 1. Buffer too small
        let small_buf = vec![0u8; 64];
        assert!(IndexReader::from_buffer(&small_buf).is_err());

        // 2. Invalid magic
        let mut bad_magic = vec![0u8; std::mem::size_of::<Header>()];
        bad_magic[0..4].copy_from_slice(b"NOPE");
        assert!(IndexReader::from_buffer(&bad_magic).is_err());

        // 3. Out-of-bounds table offset in valid header
        let mut writer = IndexWriter::new("test", "0.1.0");
        let mut buf = std::io::Cursor::new(Vec::new());
        writer.write_to(&mut buf).unwrap();
        let mut bytes = buf.into_inner();

        // Corrupt defs_offset to point way beyond buffer
        let bad_offset = (bytes.len() as u64) + 10000;
        // defs_offset is at byte 32 of Header
        bytes[32..40].copy_from_slice(&bad_offset.to_le_bytes());
        assert!(IndexReader::from_buffer(&bytes).is_err());
    }
}
