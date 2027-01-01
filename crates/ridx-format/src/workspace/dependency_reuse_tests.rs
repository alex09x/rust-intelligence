/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

fn shard(key: &str, restored: bool, restore_key: Option<&str>) -> DependencyShardInfo {
    DependencyShardInfo { unit_key: key.into(), restored, restore_key: restore_key.map(String::from), ..Default::default() }
}

#[test]
fn dependency_reuse_counts_unique_restored_units_with_keys_and_all_shards() {
    let shards =
        [shard("a", true, Some("k1")), shard("a", true, Some("k1")), shard("b", true, Some("")), shard("c", true, None), shard("d", false, Some("k4")), shard("e", false, None)];
    assert_eq!(DependencyReuse::of(&shards), DependencyReuse { restored: 1, total: 5 });
    assert_eq!(DependencyReuse::of(&[]), DependencyReuse::default());
}

#[test]
fn dependency_reuse_fields_survive_a_round_trip_and_stay_out_of_legacy_json() {
    let legacy = serde_json::to_value(shard("a", false, None)).unwrap();
    assert!(legacy.get("restored").is_none() && legacy.get("restore_key").is_none());
    let parsed: DependencyShardInfo = serde_json::from_str(r#"{"name":"a","unit_key":"a"}"#).unwrap();
    assert!(!parsed.restored && parsed.restore_key.is_none());
    let back: DependencyShardInfo = serde_json::from_value(serde_json::to_value(shard("a", true, Some("k"))).unwrap()).unwrap();
    assert!(back.restored && back.restore_key.as_deref() == Some("k"));
}
