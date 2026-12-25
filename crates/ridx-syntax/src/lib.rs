/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Zero-dependency, lossless Rust lexer and CST foundation (`ridx-syntax`).
//!
//! Guarantees for [`lex`]:
//! - Lossless round-trip: concatenating `&src[t.start as usize..t.end as usize]` across
//!   all returned tokens reproduces `src` byte-for-byte on arbitrary UTF-8 input.
//! - Panic-free and infallible: malformed or truncated overlay code (unclosed strings,
//!   raw strings, block comments, char literals, invalid escapes, stray bytes) produces
//!   tokens marked with [`HAS_ERROR`] rather than failing.
//! - Context-free atomic punctuation: multi-character operators are represented as
//!   single-character punctuation tokens with [`JOINT_NEXT`] set when adjacent with no
//!   intervening trivia.

mod char_class;
mod keyword;
mod lexer;
pub mod name_res;
mod owned_tree;
pub mod parser;
mod scan_char;
mod scan_lit;
mod scan_trivia;
pub mod sema_fn;
mod sema_macro;
mod sema_pat;
mod sema_scope;
pub mod syntax_kind;
pub mod token;
pub mod tree;
mod tree_dump;
pub mod ty_infer;
mod use_tree;

pub use char_class::is_ident_continue_char;
use char_class::is_ident_start_char;
pub use lexer::lex;
pub use owned_tree::OwnedTree;
pub use parser::{parse, parse_for_offset};
pub use syntax_kind::SyntaxKind;
pub use token::{token_at, Token, TokenKind, HAS_ERROR, JOINT_NEXT};
pub use tree::{NodeId, SyntaxTree};
pub use use_tree::{use_leaves, use_leaves_in_tokens, UseLeaf};
