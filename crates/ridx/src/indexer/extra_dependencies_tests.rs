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
use crate::indexer::last_good::sidecars;
use std::time::SystemTime;

/// The record of a build: `dep-1 net,tls wire-1` is the crate `dep` with two features, compiled against `wire-1`. Its key is its name, or
/// what stands after a `:`. Another version of the package has it in the name: `dep@2-1`.
fn build(text: &str) -> (String, Value) {
    let mut words = text.split(' ').map(|word| word.split(',').filter(|part| *part != ".").collect::<Vec<_>>());
    let (name, key) = words.next().unwrap()[0].split_once(':').unwrap_or_else(|| (text.split(' ').next().unwrap(), text.split(' ').next().unwrap()));
    let (package, hash) = name.split_once('-').unwrap();
    let (features, uses) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    let args = uses.iter().flat_map(|used| ["--extern".to_string(), format!("{}=/deps/lib{used}.rmeta", used.split('-').next().unwrap())]);
    let args: Vec<String> = ["rustc".to_string(), "-C".into(), format!("extra-filename=-{hash}")].into_iter().chain(args).collect();
    let record = json!({
        "name": package.split('@').next(), "source_root": format!("/registry/{package}"), "target": "here", "unit_key": key, "stable_crate_id": format!("id{hash}"),
        "enabled_features": features, "compiler_args": args, "is_dependency": true, "object_path": "/cache/dep.ridx",
    });
    (name.to_string(), record)
}

fn builds(texts: &[&str]) -> Records {
    texts.iter().map(|text| build(text)).collect()
}

#[test]
fn test_a_build_stands_for_those_that_have_nothing_more() {
    let cases: [(&str, &[&str], &[&str], &str); 14] = [
        ("fewer features", &["dep-1 a,b"], &["dep-2 a"], "| dep-1: dep-2"),
        ("a feature more", &["dep-1 a"], &["dep-2 a,b"], "dep-2 |"),
        ("a crate the index does not have", &[], &["dep-2 a", "dep-3 a,b"], "dep-3 | dep-3: dep-2"),
        ("compiled against one with a feature more", &["dep-1 a", "high-1 . dep-1"], &["dep-2 a,b", "high-2 . dep-2"], "dep-2 high-2 |"),
        ("and against one with fewer", &["dep-1 a,b", "high-1 . dep-1"], &["dep-2 a", "high-2 . dep-2"], "| dep-1: dep-2 high-1: high-2"),
        ("another version", &["dep@2-1 a"], &["dep-2 a"], "dep-2 |"),
        ("the same build in another file", &["dep-1:key a"], &["dep-2:key a"], "|"),
        ("the closest", &["dep-1 a,b,c", "dep-2 a,b"], &["dep-3 a"], "| dep-2: dep-3"),
        ("two targets with builds of their own", &[], &["wire-1", "x-1 a wire-1", "wire-2", "x-2 . wire-2"], "wire-1 x-1 | wire-1: wire-2 x-1: x-2"),
        ("one is compiled against a build of the index", &["wire-1"], &["wire-2 a", "x-1 a wire-2", "x-2 . wire-1"], "wire-2 x-1 x-2 |"),
        ("both are, and one uses a crate more", &["wire-1"], &["net-1", "x-1 a wire-1,net-1", "x-2 . wire-1"], "net-1 x-1 | x-1: x-2"),
        ("the one with the same build", &["wire-1", "wire-2 a", "x-1 . wire-1", "x-2 b,c wire-2"], &["wire-3 a", "x-3 . wire-3"], "| wire-2: wire-3 x-2: x-3"),
        ("a library of the workspace is no dependency", &[], &["dep-1 a app-1"], "dep-1 |"),
        ("nothing", &["dep-1 a"], &[], "|"),
    ];
    for (case, own, found, expected) in cases {
        let (own, found) = (builds(own), builds(found));
        let places = Places::find(own.values(), &found);
        let guests: Vec<&str> = places.guests.values().copied().collect();
        let others: Vec<String> = places.stands_for.iter().map(|(key, others)| format!("{key}: {}", Vec::from_iter(others.iter().map(String::as_str)).join(","))).collect();
        assert_eq!([guests.join(" ").as_str(), "|", others.join(" ").as_str()].join(" ").trim(), expected, "{case}");
    }
}

#[test]
fn test_the_index_has_the_guests_that_are_used() {
    let variant = tempfile::tempdir().unwrap();
    let deps = variant.path().join(".deps");
    fs::create_dir(&deps).unwrap();
    let (_, own) = build("dep-1 a,b");
    // The names of a record that the driver writes.
    for name in ["dep-1", "dep_id1", "dep"] {
        rewrite(&deps.join(format!("{name}.json")), &own);
    }
    let settled = |found: &[&str]| {
        let found = builds(found);
        let indexed: Vec<(PathBuf, Value)> = sidecars(&deps, SystemTime::UNIX_EPOCH).into_iter().map(|(path, record, _)| (path, record)).collect();
        let beside: Vec<String> = settle(variant.path(), &indexed, &found).into_iter().map(str::to_string).collect();
        let say = |(path, record, _): (PathBuf, Value, bool)| {
            let others = record[STANDS_FOR].as_array().map(|others| others.iter().map(|other| format!("+{}", other.as_str().unwrap())).collect::<String>());
            format!("{}{}{}", path.file_stem().unwrap().to_str().unwrap(), if is_guest(&record) { "*" } else { "" }, others.unwrap_or_default())
        };
        (sidecars(&deps, SystemTime::UNIX_EPOCH).into_iter().map(say).collect::<Vec<_>>().join(" "), beside.join(" "))
    };
    let found = ["dep-2 a", "wire-3 a", "wire-4"];
    let expected = ("dep-1+dep-2 dep+dep-2 dep_id1+dep-2 wire-3*+wire-4 wire_id3*+wire-4".to_string(), "dep-2 wire-4".to_string());
    assert_eq!(settled(&found), expected);
    let texts = || Vec::from_iter(fs::read_dir(&deps).unwrap().map(|entry| entry.unwrap()).map(|entry| (entry.path(), entry.metadata().unwrap().modified().unwrap())));
    let before = texts();
    assert_eq!(settled(&found), expected);
    assert_eq!(texts(), before, "nothing is written again");
    assert_eq!(settled(&["wire-5 a,b"]), ("dep-1 dep dep_id1 wire-5* wire_id5*".to_string(), String::new()));
    assert_eq!(settled(&[]), ("dep-1 dep dep_id1".to_string(), String::new()));

    let mut record = guest(own);
    assert!(is_guest_no_more(&mut record) && !is_guest(&record) && !is_guest_no_more(&mut record));
}

#[test]
fn test_what_the_driver_does_not_record_is_noted() {
    let dir = tempfile::tempdir().unwrap();
    let variants = ["dev-1", "dev-2"].map(|name| dir.path().join(name));
    variants.iter().for_each(|variant| fs::create_dir(variant).unwrap());
    note_unrecorded(&variants[0], ["macros-1".to_string()].into_iter());
    note_unrecorded(&variants[0], ["macros-2".to_string()].into_iter());
    note_unrecorded(&variants[1], std::iter::empty());
    assert_eq!(Vec::from_iter(unrecorded(&variants)), ["macros-1", "macros-2"]);
    assert!(!variants[1].join(UNRECORDED).exists() && unrecorded(&variants[1..]).is_empty());
}

#[test]
fn test_a_record_is_of_use_while_its_shard_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let dirs = ["one", "two"].map(|name| dir.path().join(name));
    let shard = dir.path().join("dep.ridx");
    for (at, object) in [(&dirs[0], "/no/shard.ridx".to_string()), (&dirs[1], shard.display().to_string())] {
        let (_, mut record) = build("dep-1 a");
        record["object_path"] = object.into();
        fs::create_dir(at).unwrap();
        rewrite(&at.join("dep-1.json"), &record);
    }
    assert!(recorded(&dirs, "dep-1").is_none());
    fs::write(&shard, "").unwrap();
    assert_eq!(recorded(&dirs, "dep-1").unwrap()["object_path"], shard.display().to_string());
    assert!(recorded(&dirs, "dep-2").is_none() && recorded(&dirs[..1], "dep-1").is_none());
}
