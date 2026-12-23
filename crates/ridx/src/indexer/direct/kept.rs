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

use super::coverage::canonical;
use super::cutoff::UnitEntry;
use super::graph::UnitOutcome;
use crate::indexer::last_good::kept_from_elsewhere;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Whether the unit's sidecar says its index was kept from another configuration.
pub(crate) fn is_kept(sidecar: &Path) -> bool {
    super::units::read_record(sidecar).is_some_and(|record| kept_from_elsewhere(&record))
}

/// How the turn of the unit `target_id` ends when its index was kept: behind a crate that did not build after a manifest
/// or lock edit, its arguments are those of another configuration, and Cargo builds it (review of PR #24). `None` for a
/// unit to compile. `changed` are the units with an edited source.
pub(super) fn outcome(target_id: &str, units: &HashMap<String, UnitEntry>, changed: &HashSet<String>, not_built_here: &[PathBuf]) -> Option<UnitOutcome> {
    let (crate_name, _, env, ..) = units.get(target_id).filter(|unit| is_kept(&unit.4))?;
    // Unless its package cannot build here: Cargo would leave it out again, and it keeps that index.
    if env.get("CARGO_MANIFEST_DIR").is_some_and(|d| not_built_here.contains(&canonical(Path::new(d)))) {
        eprintln!("[ridx-direct] '{crate_name}' cannot build on this platform: it keeps the index of another configuration");
        return Some(UnitOutcome::BuiltWithErrors);
    }
    // Or it needs features this configuration leaves off, and only a dependency changed: Cargo's check leaves it out too
    // (every save in the crate it uses went to Cargo, 20 to 45 s).
    if !changed.contains(target_id) && needs_features_off_here(target_id, units) {
        eprintln!("[ridx-direct] '{crate_name}' needs features this configuration leaves off: it keeps the index of another configuration");
        return Some(UnitOutcome::BuiltWithErrors);
    }
    eprintln!("[ridx-direct] fallback to Cargo: '{crate_name}' was kept from the index of another configuration");
    Some(UnitOutcome::Failed)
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
    use std::fs;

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
