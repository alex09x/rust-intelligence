/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

const TARGET: &str = "x86_64-unknown-linux-gnu";
/// The packages of the workspace, each with the one it uses. The last one is of the registry.
const PACKAGES: [(&str, Option<&str>); 5] = [("low", None), ("mid", Some("low")), ("app", Some("mid")), ("tool", Some("either")), ("either", None)];

/// A workspace, and what its earlier variants had.
struct Ws {
    root: PathBuf,
    graph: ResolvedFeatureGraph,
    manifests: HashMap<PathBuf, Earlier>,
    records: HashMap<PathBuf, Vec<Candidate>>,
}

impl Ws {
    fn new(dir: &Path) -> Self {
        let root = canonical(dir).unwrap();
        let node = |(name, dep): (&str, Option<&str>)| {
            let deps = Vec::from_iter(dep.map(str::to_string));
            let node = ResolvedPackageNode {
                id: name.into(),
                name: name.into(),
                crate_name: name.into(),
                version: "0.1.0".into(),
                feature_key: name.into(),
                manifest_dir: root.join(name),
                is_workspace_member: name != "either",
                enabled_features: vec![],
                normal_or_build_deps: deps.clone(),
                all_deps: deps,
                feature_activated_deps: vec![],
                build_deps: vec![],
                targets: vec![],
            };
            (name.to_string(), node)
        };
        let graph = ResolvedFeatureGraph {
            effective_target: TARGET.into(),
            host_triple: Some(TARGET.into()),
            nodes: BTreeMap::from(PACKAGES.map(node)),
            active_ids: BTreeSet::from(PACKAGES.map(|(name, _)| name.to_string())),
            crate_features: BTreeMap::new(),
        };
        let ws = Self { root, graph, manifests: HashMap::new(), records: HashMap::new() };
        for file in ["Cargo.toml", "Cargo.lock"]
            .map(str::to_string)
            .into_iter()
            .chain(PACKAGES.into_iter().flat_map(|(name, _)| [format!("{name}/Cargo.toml"), format!("{name}/src/lib.rs")]))
        {
            ws.write(&file, "");
        }
        ws
    }

    fn write(&self, file: &str, text: &str) {
        let file = self.root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// Indexes the workspace as it is now into the variant `name`, with `features` for `mid`.
    fn index(&mut self, name: &str, features: &[&str]) {
        let variant = self.root.join("target/variants").join(name);
        fs::create_dir_all(&variant).unwrap();
        let of = |package: &str| if package == "mid" { features } else { &[] };
        let manifest = json!({
            "version": "2.0", "format_version": 1, "generation": 1, "driver_toolchain": "", "active_variant_id": name, "variant_dir": name, "profile": "dev", "target": null,
            "crate_features": PACKAGES.map(|(package, _)| (package, of(package))).into_iter().collect::<BTreeMap<_, _>>(),
            "workspace_root": self.root, "config_hashes": compute_workspace_config_hashes(&self.root),
        });
        self.manifests.insert(variant.clone(), (serde_json::from_value(manifest.clone()).unwrap(), manifest));
        for (package, _) in PACKAGES {
            let (dir, shard) = (self.root.join(package), variant.join(format!("{package}.ridx")));
            fs::write(&shard, "").unwrap();
            let source = dir.join("src/lib.rs");
            let hash = ridx_format::normalized_source_hash(&fs::read(&source).unwrap());
            let source = source.canonicalize().unwrap().display().to_string();
            let record = json!({
                "name": package, "version": "0.1.0", "source_root": dir, "object_path": shard, "is_dependency": package == "either", "target": TARGET,
                "enabled_features": of(package), "own_sources": [source], "file_hashes": { source: hash },
            });
            self.records.entry(dir).or_default().push((variant.clone(), variant.join(".deps").join(format!("{package}.json")), record));
        }
    }

    fn earlier(&self) -> Variants<'_> {
        Variants::new(&self.graph, self.manifests.clone(), self.records.clone())
    }

    /// The variants that have `package`, the closest to now first.
    fn order(&self, package: &str) -> Vec<String> {
        self.earlier().of(&self.graph.nodes[package]).unwrap().iter().map(|variant| name_of(variant)).collect()
    }

    /// The variant that `package` is taken from.
    fn pick(&self, package: &str) -> Option<String> {
        self.earlier().pick(&self.graph.nodes[package]).map(|variant| name_of(&variant))
    }

    fn fit(&self, variant: &str, package: &str) -> Fit {
        self.earlier().fit(&self.root.join("target/variants").join(variant), &self.graph.nodes[package])
    }
}

fn name_of(variant: &Path) -> String {
    variant.file_name().unwrap().to_string_lossy().into_owned()
}

/// A crate is indexed against the crates it uses. After a switch of the branch and back `app` was taken from the variant of
/// before, where it had been compiled against another text of `mid`: `mid().go()` was a use of the method of another type.
#[test]
fn test_a_crate_comes_from_where_those_it_uses_were_as_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Ws::new(dir.path());
    ws.index("one", &[]);
    ws.write("mid/src/lib.rs", "pub fn mid() {}\n");
    ws.index("two", &[]);
    assert!(ws.fit("one", "app").is_same && !ws.fit("one", "mid").is_same, "the text of `app` is the same in both");
    assert_eq!(["low", "mid", "app", "tool"].map(|package| ws.pick(package)), ["one", "two", "two", "one"].map(|variant| Some(variant.to_string())));

    // `low` as in the first, `mid` as in the second: none had `app` with both.
    ws.write("low/src/lib.rs", "pub fn low() {}\n");
    ws.index("three", &[]);
    ws.write("mid/src/lib.rs", "");
    assert_eq!(["low", "app", "tool"].map(|package| ws.pick(package)), [Some("three".to_string()), None, Some("one".to_string())]);
}

/// Cargo names a crate by all it is compiled with, and finds it compiled under the name it had where that was as now.
#[test]
fn test_the_variants_in_which_more_was_as_now_come_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Ws::new(dir.path());
    let was = |ws: &mut Ws, name: &str, file: &str| {
        ws.write(file, "# Otherwise.\n");
        ws.index(name, &[]);
        ws.write(file, "");
    };
    was(&mut ws, "toolchain", "rust-toolchain.toml");
    fs::remove_file(ws.root.join("rust-toolchain.toml")).unwrap();
    was(&mut ws, "lock", "Cargo.lock");
    was(&mut ws, "mid", "mid/Cargo.toml");
    ws.index("features", &["more"]);
    ws.index("now", &[]);
    for package in ["low", "tool"] {
        assert_eq!(ws.order(package), ["mid", "features", "now", "lock", "toolchain"], "`mid` is nothing to `{package}`");
    }
    for package in ["mid", "app"] {
        assert_eq!(ws.order(package), ["now", "lock", "toolchain", "mid", "features"], "{package}");
    }
    assert_eq!(ws.fit("features", "mid"), Fit::default());
    assert!(ws.fit("features", "app").is_same, "its own features are the same");
}

#[test]
fn test_a_dependency_whose_index_was_deleted_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Ws::new(dir.path());
    ws.index("one", &[]);
    assert_eq!(ws.fit("one", "either"), Fit { has_features: true, is_same: true, is_gone: false });
    fs::remove_file(ws.root.join("target/variants/one/either.ridx")).unwrap();
    assert_eq!(ws.fit("one", "either"), Fit { has_features: true, is_same: false, is_gone: true });
    // The shard of a crate of the workspace is made again in any case.
    fs::remove_file(ws.root.join("target/variants/one/low.ridx")).unwrap();
    assert_eq!(ws.fit("one", "low"), Fit { has_features: true, is_same: false, is_gone: false });
}
