/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! How many of the dependency units of the loaded index were restored from a store.

use super::{DependencyShardInfo, WorkspaceIndex};
use std::collections::HashSet;

/// `restored` units with a nonempty restore key out of `total` dependency shards. The total includes shards that cannot be
/// cached, so it is not the number of restores attempted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DependencyReuse {
    pub restored: usize,
    pub total: usize,
}

impl DependencyReuse {
    /// Counts each unit once, by its unit key (a shard without one counts as its own unit).
    pub fn of(shards: &[DependencyShardInfo]) -> Self {
        let (mut seen, mut restored_keys) = (HashSet::new(), HashSet::new());
        let (mut total, mut restored) = (0, 0);
        for (i, shard) in shards.iter().enumerate() {
            let unit = if shard.unit_key.is_empty() { format!("\0{i}") } else { shard.unit_key.clone() };
            if seen.insert(unit.clone()) {
                total += 1;
            }
            if shard.restored && shard.restore_key.as_deref().is_some_and(|k| !k.is_empty()) && restored_keys.insert(unit) {
                restored += 1;
            }
        }
        Self { restored, total }
    }
}

impl WorkspaceIndex {
    /// The reuse counts of the manifest this index was loaded from, kept at load so no request reads the manifest.
    pub fn dependency_reuse(&self) -> DependencyReuse {
        self.dependency_reuse
    }
}

#[cfg(test)]
#[path = "dependency_reuse_tests.rs"]
mod tests;
