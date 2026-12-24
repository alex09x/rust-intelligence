/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The numbers that crates, files, modules and definitions go by.

/// Dense crate or compilation-unit identifier (`u32::MAX` = absent sentinel).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CrateId(pub u32);

impl CrateId {
    pub const NONE: Self = Self(u32::MAX);
    /// Synthetic crate slot used for dirty-file local items not yet present in the compiler index.
    pub const LOCAL_OVERLAY: Self = Self(u32::MAX - 1);

    #[inline]
    pub const fn is_some(self) -> bool {
        self.0 != Self::NONE.0
    }
}

impl Default for CrateId {
    #[inline]
    fn default() -> Self {
        Self::NONE
    }
}

/// Dense source-file identifier inside a [`SourceDb`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(pub u32);

impl FileId {
    pub const NONE: Self = Self(u32::MAX);

    #[inline]
    pub const fn is_some(self) -> bool {
        self.0 != Self::NONE.0
    }
}

impl Default for FileId {
    #[inline]
    fn default() -> Self {
        Self::NONE
    }
}

/// Dense module identifier inside a crate's [`super::mod_tree::ModuleTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleId(pub u32);

impl ModuleId {
    pub const ROOT: Self = Self(0);
    pub const NONE: Self = Self(u32::MAX);

    #[inline]
    pub const fn is_some(self) -> bool {
        self.0 != Self::NONE.0
    }
}

impl Default for ModuleId {
    #[inline]
    fn default() -> Self {
        Self::NONE
    }
}

/// Compact 8-byte global definition key (`(CrateId, def_index)`), mapping 1-to-1 to `(shard_idx, def_idx)`
/// in `WorkspaceIndex` or `(CrateId::LOCAL_OVERLAY, local_idx)` for dirty-file definitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GlobalDefId {
    pub krate: CrateId,
    pub index: u32,
}

impl GlobalDefId {
    pub const NONE: Self = Self { krate: CrateId::NONE, index: u32::MAX };

    #[inline]
    pub const fn new(krate: CrateId, index: u32) -> Self {
        Self { krate, index }
    }

    #[inline]
    pub const fn is_some(self) -> bool {
        self.krate.is_some() && self.index != u32::MAX
    }

    #[inline]
    pub const fn is_overlay(self) -> bool {
        self.krate.0 == CrateId::LOCAL_OVERLAY.0 && self.index != u32::MAX
    }

    /// The number of a module that only the text of its crate has: the index has none for it.
    #[inline]
    pub const fn of_new_module(module: ModuleId) -> Self {
        Self::new(CrateId::LOCAL_OVERLAY, 0xC000_0000 | module.0)
    }

    /// The module [`Self::of_new_module`] numbered.
    #[inline]
    pub const fn new_module(self) -> Option<ModuleId> {
        if self.is_overlay() && self.index >> 28 == 0xC {
            Some(ModuleId(self.index & 0x0FFF_FFFF))
        } else {
            None
        }
    }
}

impl Default for GlobalDefId {
    #[inline]
    fn default() -> Self {
        Self::NONE
    }
}
