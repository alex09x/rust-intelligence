/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! LSP intelligence handlers: hover, completion, signature help, and inlay hints.

pub mod auto_import;
pub mod completion;
mod completion_builtin;
pub mod completion_call;
pub(crate) mod completion_docs;
pub mod completion_edits;
pub(crate) mod completion_import;
mod completion_keywords;
mod completion_macro;
mod completion_path;
mod completion_receiver;
pub(crate) mod completion_response;
mod completion_scope;
mod completion_spelling;
mod completion_symbols;
pub(crate) mod completion_use;
mod declared_vis;
pub mod fallback_completion;
pub(crate) mod fn_params;
pub mod generic_completion;
pub mod hints;
pub mod hover;
mod hover_binding;
pub(crate) mod hover_decl;
pub(crate) mod hover_doc;
pub mod hover_enrich;
pub(crate) mod hover_generics;
pub(crate) mod hover_render;
mod hover_unindexed;
mod hover_word;
mod imported_at;
pub mod inlay;
mod live_completion;
pub(crate) mod missing_name;
mod open_item;
pub mod owner_completion;
mod package_roots;
pub mod scope_cache;
pub mod self_completion;
mod self_members;
pub mod signature;
mod signature_decl;
pub(crate) mod signature_fmt;
mod signature_literal;
mod std_import;
pub mod syntax_pos;
mod types_now;
pub(crate) mod use_place;
pub(crate) mod use_tree;

#[cfg(test)]
pub mod tests;

pub use auto_import::*;
pub use completion::*;
pub(crate) use completion_receiver::before_dot as receiver_before_dot;
pub use fallback_completion::*;
pub use hints::*;
pub use hover::*;
pub use signature::*;
pub use syntax_pos::*;
