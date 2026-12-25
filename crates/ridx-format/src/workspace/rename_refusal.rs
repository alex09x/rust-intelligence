/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Explicit refusal values and diagnostic reasons for `textDocument/prepareRename` and `textDocument/rename`.

/// Structured reason why renaming a resolved symbol is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameRefusal {
    /// Cursor does not resolve to a named identifier.
    EmptySymbol,
    /// Target symbol belongs to an external dependency or sysroot crate.
    ExternalSymbol { name: String },
    /// Target is a crate of the workspace: its name is written in `Cargo.toml`.
    CrateName { name: String },
    /// Target symbol is the `fn main` entrypoint of a Cargo `bin`, `example`, or `harness = false` target.
    CargoMainEntrypoint { target_kind: String, target_name: String },
    /// Target symbol is an associated item of an external trait.
    ExternalTraitItem { name: String, trait_path: String },
    /// Target symbol is re-exported across crates with unmerged alias references.
    UnmergedReexport { path: String },
    /// A single identifier token in a macro invocation binds to multiple distinct definitions.
    MacroCallDualBoundToken { name: String },
    /// Target inherent method is synthesized from a string literal in a workspace `proc-macro` crate.
    ProcMacroStringCoupled { name: String, crate_name: String },
    /// The name stands for something else as well in the body of a macro: which of them depends on the call.
    NameInMacro { name: String, file: String, line: u32, other: String },
    /// The body of a macro of a dependency has the name.
    NameInOtherMacro { name: String, file: String, line: u32 },
    /// An unindexed Cargo target references a method name shared by multiple in-scope owners.
    UnindexedTargetAmbiguous { name: String, file: String },
}

impl RenameRefusal {
    /// Formats the refusal reason for `textDocument/rename`.
    pub fn message(&self) -> String {
        match self {
            Self::EmptySymbol => "No renameable symbol found at this position".to_string(),
            Self::ExternalSymbol { name } => format!("Cannot rename external symbol '{name}'"),
            Self::CrateName { name } => format!("Cannot rename crate '{name}': its name comes from Cargo.toml"),
            Self::CargoMainEntrypoint { target_kind, target_name } => {
                format!("Cannot rename Cargo {target_kind} entrypoint function 'main' in target '{target_name}'")
            }
            Self::ExternalTraitItem { name, trait_path } => {
                format!("Cannot rename associated item '{name}' of external trait '{trait_path}'")
            }
            Self::UnmergedReexport { .. } => "symbol is re-exported; cross-crate references may be incomplete".to_string(),
            Self::MacroCallDualBoundToken { name } => {
                format!("Cannot rename symbol '{name}': macro call token binds to multiple definitions")
            }
            Self::ProcMacroStringCoupled { name, crate_name } => {
                format!("Cannot rename symbol '{name}': identifier is synthesized from string literal in proc-macro crate '{crate_name}'")
            }
            Self::NameInMacro { name, file, line, other } => {
                format!("Cannot rename '{name}': the name in the body of a macro, line {line} of {file}, stands for {other}, too")
            }
            Self::NameInOtherMacro { name, file, line } => {
                format!("Cannot rename '{name}': a macro of a dependency that is called there has the name in its body, line {line} of {file}")
            }
            Self::UnindexedTargetAmbiguous { name, file } => {
                format!("Cannot rename symbol '{name}': ambiguous unindexed reference in '{file}'")
            }
        }
    }

    /// Formats the refusal reason for `textDocument/prepareRename`.
    pub fn prepare_message(&self) -> String {
        match self {
            Self::EmptySymbol => "Cannot prepare rename: no identifier found at this position".to_string(),
            other => other.message(),
        }
    }
}
