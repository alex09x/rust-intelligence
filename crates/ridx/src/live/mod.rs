/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Live compiler-free name resolution and type inference adapter over `WorkspaceIndex` (`v5` `.ridx` mmap shards).

mod asked;
mod changed_texts;
mod disk_text;
mod kept;
mod left_out;
mod libraries;
mod macros_by_place;
pub mod meta;
mod new_files;
mod other_crate;
mod parsed;
mod path_members;
mod places;
pub mod query;
mod query_cfg;
mod query_cursor;
mod query_defs;
mod query_dot;
mod query_expr;
mod query_hidden;
mod query_infer;
mod query_level;
mod query_loc;
mod query_members;
mod query_name;
mod query_path;
mod query_postfix;
mod query_scope;
mod query_state;
mod query_state_files;
mod query_ty_fmt;
mod query_unit;
mod ty_db;
mod ty_fmt;
mod types_now;
pub mod v5_db;
pub mod v5_db_queries;
pub mod v5_impl_bounds;
mod v5_impl_fit;
pub mod v5_lazy;
pub mod v5_macro_res;
pub mod v5_refs;
pub mod v5_shard;
pub mod v5_trait_solve;
pub mod v5_ty_bounds;
pub mod v5_ty_db;
pub mod v5_ty_defaults;
pub mod v5_ty_inst;
pub mod v5_ty_lower;
pub mod v5_ty_proj;
pub mod v5_ty_tables;
mod visibility;

#[cfg(test)]
mod query_edit_tests;
#[cfg(test)]
mod query_tests;

pub(crate) use libraries::closest_folder;
pub use meta::{load_reader_metas, CorpusFile, CorpusSourceDb, LineIndex, ReaderMeta};
pub use query::{Cand, DotCompletion, LiveDb, LiveLocation, LiveTy};
pub(crate) use query_cfg::inside_call;
pub use query_expr::{ExprType, Method, Takes};
pub use query_level::ModuleLevel;
pub use query_name::NameTarget;
pub use query_path::{BehindPath, PathName};
pub(crate) use query_postfix::{place_of, with_operators};
pub use query_postfix::{Place, PostfixFacts, TryEnum};
pub use query_scope::{NameAt, ScopeName};
pub use types_now::{OldCode, TypeNow};
pub use v5_db::{LiveState, RidxV5ItemDb, CRATE_ROOT_DEF_IDX, IMPL_SYNTH_BIT, PROC_MACRO_SYNTH_BIT, TY_DEF_SYNTH_BIT};
pub use v5_lazy::PoolStr;
pub use v5_ty_lower::{lower_v5_ty, ParamRemap};
