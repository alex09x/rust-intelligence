/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Units whose index was kept from another configuration: behind a crate that did not build after a manifest edit, or
//! a target only a check with features this configuration leaves off builds.

use super::cutoff::UnitEntry;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

/// Whether the unit's sidecar says its index was kept from another configuration.
pub(crate) fn is_kept(sidecar: &Path) -> bool {
    fs::read(sidecar).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).is_some_and(|j| j.get("kept_from").is_some())
}

/// The features a unit was compiled with (`--cfg feature="…"`).
fn features_of(args: &[String]) -> HashSet<&str> {
    args.windows(2).filter(|w| w[0] == "--cfg").filter_map(|w| w[1].strip_prefix("feature=\"")?.strip_suffix('"')).collect()
}

/// Whether the kept unit `target_id` was compiled with a feature that no unit of its package built for this
/// configuration enables: a target with `required-features` this configuration leaves off. Cargo's check leaves it out,
/// and the check of such targets, run with their features, failed and kept it (a UI binary needing a feature whose
/// dependencies do not build on this platform). `false` when no unit of the package was built for this configuration.
pub(crate) fn needs_features_off_here(target_id: &str, units: &HashMap<String, UnitEntry>) -> bool {
    let Some((_, args, env, ..)) = units.get(target_id) else { return false };
    let Some(dir) = env.get("CARGO_MANIFEST_DIR") else { return false };
    let mut here: Option<HashSet<&str>> = None;
    for (tid, (_, other_args, other_env, _, sidecar)) in units {
        if tid != target_id && other_env.get("CARGO_MANIFEST_DIR") == Some(dir) && !is_kept(sidecar) {
            here.get_or_insert_with(HashSet::new).extend(features_of(other_args));
        }
    }
    here.is_some_and(|here| features_of(args).iter().any(|f| !here.contains(f)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(dir: &str, features: &[&str], sidecar: &Path) -> UnitEntry {
        let args = features.iter().flat_map(|f| ["--cfg".to_string(), format!("feature=\"{f}\"")]).collect();
        ("u".into(), args, HashMap::from([("CARGO_MANIFEST_DIR".to_string(), dir.to_string())]), HashMap::new(), sidecar.to_path_buf())
    }

    #[test]
    fn test_a_kept_unit_built_with_a_feature_this_configuration_leaves_off() {
        let dir = tempfile::tempdir().unwrap();
        let (kept, current) = (dir.path().join("kept.json"), dir.path().join("current.json"));
        fs::write(&kept, r#"{"kept_from":"dev-0"}"#).unwrap();
        fs::write(&current, "{}").unwrap();
        let mut units = HashMap::from([
            ("lib".to_string(), unit("/w", &["default", "cli"], &current)),
            ("ui".to_string(), unit("/w", &["default", "cli", "ui"], &kept)),
            ("other".to_string(), unit("/x", &["default", "gui"], &kept)),
        ]);
        assert!(is_kept(&kept) && !is_kept(&current));
        assert!(needs_features_off_here("ui", &units), "`ui` is enabled by no unit of this configuration");
        assert!(!needs_features_off_here("other", &units), "no unit of its package was built here: nothing to compare");
        units.insert("ui".to_string(), unit("/w", &["default", "cli"], &kept));
        assert!(!needs_features_off_here("ui", &units), "the features of this configuration: kept for another reason");
    }
}
