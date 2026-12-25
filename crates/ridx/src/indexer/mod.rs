/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Cargo indexing orchestration, variant hashing, driver invocation, and manifest publishing.

mod adopt;
pub mod builder;
pub mod cargo;
mod cargo_units;
mod check;
pub mod direct;
pub mod driver;
mod extra_dependencies;
mod extra_libraries;
pub mod feature_graph;
mod feature_seed;
mod kept_files;
mod last_good;
mod left_out_check;
pub mod low_memory;
pub mod manifest;
pub mod no_build;
mod not_indexed;
pub mod orchestrate;
pub(crate) mod replace_file;
pub mod required_features;
mod run_report;
pub mod seeding;
pub mod session;
pub mod session_report;
mod session_units;
pub mod shards;
pub(crate) mod shared_cache;
pub mod source_snapshots;
pub mod stand_ins;
pub mod types;
pub(crate) mod unfinished;
pub(crate) mod unused;
pub mod variant;
mod variant_states;

#[cfg(test)]
pub mod tests;

pub use builder::*;
pub use cargo::*;
pub use direct::*;
pub use driver::*;
pub use feature_graph::*;
pub use manifest::*;
pub use orchestrate::*;
pub use seeding::*;
pub use shards::*;
pub use types::*;
pub use variant::*;
