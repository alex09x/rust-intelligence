/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! LSP editing handlers: rename, formatting, code actions, and commands.

pub mod action_adt;
mod action_adt_has_new;
pub mod action_adt_traits;
pub mod action_assists;
pub mod action_assists_edit;
mod action_conversion_conflict;
pub mod action_crate_checks;
mod action_default_extract;
mod action_default_macro;
pub mod action_default_members;
mod action_default_methods;
mod action_default_prelude;
mod action_default_qualify;
pub mod action_default_resolve;
pub mod action_default_safety;
pub mod action_default_scope;
pub mod action_default_ufcs;
mod action_default_use;
pub mod action_doc_template;
mod action_expand_macro;
pub mod action_explicit_type;
mod action_extract_fn;
pub mod action_extract_lit;
pub mod action_extract_lit_name;
mod action_extract_variable;
pub mod action_generics;
pub mod action_generics_closure;
pub mod action_generics_helpers;
pub mod action_generics_sub;
pub mod action_inline_callers;
mod action_inline_callers_body;
pub mod action_inline_callers_cross;
pub mod action_inline_callers_early_return;
mod action_inline_callers_format;
pub mod action_inline_callers_helpers;
mod action_inline_callers_macros;
mod action_inline_callers_members;
mod action_inline_callers_params;
mod action_inline_callers_qualify;
mod action_inline_callers_recv;
mod action_inline_callers_sites;
pub mod action_inline_callers_transform;
mod action_inline_callers_vis;
pub mod action_inline_local;
pub mod action_inline_macro;
mod action_inline_macro_text;
mod action_inline_variable;
mod action_nested_fn_cfg;
pub mod action_parse;
pub mod action_parse_decl;
pub mod action_parse_enclosing;
pub mod action_parse_items;
pub mod action_parse_lex;
mod action_promote_const;
pub mod action_qualified_use;
pub mod action_raw_string;
pub mod action_struct_conv;
mod action_struct_conv_attrs;
mod action_struct_conv_deref;
mod action_struct_conv_fields;
pub mod action_struct_conv_helpers;
mod action_struct_conv_index;
mod action_struct_conv_macro;
mod action_struct_conv_named;
mod action_struct_conv_outside;
pub(crate) mod action_struct_conv_tuple_fields;
mod action_struct_conv_value_use;
mod action_suggest_name;
mod action_wrap_return;
pub mod actions;
pub(in crate::lsp) mod alias_again;
pub(in crate::lsp) mod alias_names;
pub(in crate::lsp) mod alias_scopes;
pub mod apply_registry;
mod assist_current;
mod assist_ids;
mod assist_locals;
pub mod atomic_write;
pub(crate) mod cargo_meta;
pub mod commands;
pub(in crate::lsp) mod declared_files;
pub mod detached_rename;
mod extract_binding;
mod extract_effect;
mod extract_place;
mod extract_shape;
pub mod format;
mod format_indent;
pub mod ident;
pub mod linked;
pub mod organize;
pub mod prepare_rename;
pub(crate) mod public_path;
pub mod ref_span;
pub mod rename;
pub mod rename_alias_mod;
mod rename_lifetime;
pub mod rename_special;
pub mod rename_unindexed;
pub mod safe_delete;
mod safe_delete_edges;
mod safe_delete_fresh;
mod safe_delete_scan;
pub(in crate::lsp) mod shorthand;
pub(crate) mod spelling;
pub(crate) mod ssr;
pub(in crate::lsp) mod test_code;

#[cfg(test)]
pub(crate) mod tests;

pub use actions::*;
pub use atomic_write::commit_closed_writes_atomic;
pub use commands::*;
pub use format::*;
pub use ident::*;
pub use linked::*;
pub use organize::*;
pub use ref_span::*;
pub use rename::*;
