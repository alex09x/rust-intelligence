/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What an index does not have: the targets of the workspace's packages that no compiler run has left data of.

use super::WorkspaceIndex;

/// Why an index has no data for a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WhyNotIndexed {
    /// The compiler stopped in it before it could tell anything, as at a brace that is not closed.
    DoesNotCompile,
    /// A crate that it needs was not compiled.
    Dependency,
    /// A crate that it needs does not build on this platform.
    Platform,
    /// A build script did not compile or did not end well: that of its package, or of one that it needs.
    BuildScript,
    /// The index was made for one package, and the target is of another.
    OtherPackage,
    /// The check does not compile it: a test with `test = false`, the unit tests of a program behind features, or a build script in an
    /// index that is made without them.
    LeftOut,
    /// The builder did not come to it and does not tell why. It is this too when a later version gave a reason of its own.
    #[serde(other)]
    Unknown,
}

/// A target that an index has no data for, or its tests.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NotIndexed {
    pub package: String,
    /// The name of the target as Cargo has it: `my-app`.
    pub target: String,
    /// `lib`, `bin`, `test`, `example`, `bench` or `custom-build`.
    pub kind: String,
    /// Whether it is the target compiled with its unit tests. A test such as `tests/api.rs` is a target itself.
    pub tests: bool,
    pub reason: WhyNotIndexed,
    /// The packages that `reason` is about.
    #[serde(default)]
    pub needs: Vec<String>,
}

impl WorkspaceIndex {
    /// The targets of the workspace that this index has no data for. `None` when the run that made it did not tell, as one of a
    /// version before 0.6.0.
    pub fn not_indexed(&self) -> Option<&[NotIndexed]> {
        self.not_indexed.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_of_a_later_version_is_none_that_is_known() {
        let text = r#"[{"package": "my-app", "target": "it", "kind": "test", "tests": false, "reason": "buildScript", "needs": ["proto"]},
            {"package": "my-app", "target": "my-app", "kind": "lib", "tests": true, "reason": "ofLater"}]"#;
        let listed: Vec<NotIndexed> = serde_json::from_str(text).unwrap();
        assert_eq!((listed[0].reason, listed[1].reason), (WhyNotIndexed::BuildScript, WhyNotIndexed::Unknown));
        assert_eq!((listed[0].needs.len(), listed[1].needs.len()), (1, 0));
        assert_eq!(serde_json::to_value(&listed[0]).unwrap(), serde_json::from_str::<serde_json::Value>(text).unwrap()[0]);
    }
}
