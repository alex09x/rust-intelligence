/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The units a workspace check compiles, as Cargo plans them: `cargo check --unit-graph`, an unstable flag that
//! `RUSTC_BOOTSTRAP=1` allows on a stable toolchain. `cargo metadata` does not say which targets a check selects as
//! tests or benches (`bench = true` under `test = false`), which run under `harness = false`, which library is built
//! twice (once as a build dependency), or which required features another package turns on (review of PR #24); the
//! unit graph does. A unit compiled as a test and one compiled plainly are not told apart there, so units are counted.

use super::coverage::{canonical, Selection};
use crate::indexer::cargo;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A target of a workspace package: package name, crate name, crate root.
pub(crate) type Key = (String, String, PathBuf);

/// The units Cargo plans for a target, the workspace libraries they take an `--extern` for, and the features each has.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Planned {
    pub(crate) count: usize,
    pub(crate) externs: BTreeSet<String>,
    pub(crate) features: BTreeSet<BTreeSet<String>>,
}

/// The names in the JSON array `list`.
pub(super) fn names_in(list: &Value) -> BTreeSet<String> {
    list.as_array().into_iter().flatten().filter_map(|name| name.as_str().map(str::to_string)).collect()
}

/// The plan of `cargo check --workspace --all-targets` with `selection`; `None` when Cargo does not give one.
pub(crate) fn plan(manifest_path: &Path, selection: Selection, metadata: &Value) -> Option<HashMap<Key, Planned>> {
    let mut cmd = Command::new(cargo::program());
    cmd.args(["check", "--workspace", "--all-targets", "--unit-graph", "-Z", "unstable-options"]).env("RUSTC_BOOTSTRAP", "1");
    cargo::of_manifest(&mut cmd, manifest_path);
    // As the check: without a lock file it would choose the versions of all dependencies otherwise.
    if manifest_path.with_file_name("Cargo.lock").is_file() {
        cmd.arg(cargo::ANY_RUST_VERSION);
    }
    if let Some(f) = selection.features {
        cmd.args(["--features", f]);
    }
    if selection.no_default {
        cmd.arg("--no-default-features");
    }
    if selection.all {
        cmd.arg("--all-features");
    }
    if let Some(t) = selection.target {
        cmd.args(["--target", t]);
    }
    let output = cmd.output().ok().filter(|o| o.status.success())?;
    let graph = serde_json::from_slice::<Value>(&output.stdout).ok()?;
    graph["units"].is_array().then(|| from_graph(&graph, metadata))
}

/// The workspace's check units in `graph`, by target.
pub(crate) fn from_graph(graph: &Value, metadata: &Value) -> HashMap<Key, Planned> {
    let members: HashSet<&str> = metadata["workspace_members"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let names: HashMap<&str, &str> = metadata["packages"].as_array().into_iter().flatten().filter_map(|p| Some((p["id"].as_str()?, p["name"].as_str()?))).collect();
    let units = graph["units"].as_array().map(Vec::as_slice).unwrap_or_default();
    let is_lib = |u: &Value| !u["target"]["kind"].as_array().into_iter().flatten().any(|k| matches!(k.as_str(), Some("bin" | "test" | "bench" | "example" | "custom-build")));
    let mut plan: HashMap<Key, Planned> = HashMap::new();
    for unit in units.iter().filter(|u| u["mode"] == "check") {
        let Some(id) = unit["pkg_id"].as_str().filter(|id| members.contains(id)) else { continue };
        let (Some(name), Some(src)) = (unit["target"]["name"].as_str(), unit["target"]["src_path"].as_str()) else { continue };
        let entry = plan.entry((names.get(id).copied().unwrap_or_default().to_string(), name.replace('-', "_"), canonical(Path::new(src)))).or_default();
        entry.count += 1;
        entry.features.insert(names_in(&unit["features"]));
        for dep in unit["dependencies"].as_array().into_iter().flatten() {
            let Some(d) = dep["index"].as_u64().and_then(|i| units.get(i as usize)) else { continue };
            if d["pkg_id"].as_str().is_some_and(|id| members.contains(id)) && is_lib(d) {
                entry.externs.extend(dep["extern_crate_name"].as_str().map(str::to_string));
            }
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::from_graph;
    use serde_json::json;
    use std::path::PathBuf;

    #[test]
    fn test_the_plan_counts_each_targets_units_and_its_workspace_externs() {
        let (core, app) = ("path+file:///ws/core1#0.1.0", "path+file:///ws/app#0.1.0");
        let metadata = json!({ "workspace_members": [core, app], "packages": [{ "id": core, "name": "core1" }, { "id": app, "name": "app" }] });
        let target = |name: &str, kind: &str, src: &str| json!({ "name": name, "kind": [kind], "src_path": src });
        let unit = |pkg: &str, t: serde_json::Value, mode: &str, deps: &[(usize, &str)]| json!({ "pkg_id": pkg, "target": t, "mode": mode, "dependencies": deps.iter().map(|(i, n)| json!({ "index": i, "extern_crate_name": n })).collect::<Vec<_>>() });
        let lib = target("core1", "lib", "/ws/core1/src/lib.rs");
        let graph = json!({ "units": [
            unit(app, target("app", "bin", "/ws/app/src/main.rs"), "check", &[(1, "core1"), (6, "serde")]),
            unit(core, lib.clone(), "check", &[]),
            // The same library as a test (the graph does not say so), and once more for a bench under `test = false`.
            unit(core, lib.clone(), "check", &[]),
            unit(app, target("app", "bin", "/ws/app/src/main.rs"), "check", &[(1, "core1")]),
            unit(core, target("b", "bench", "/ws/core1/benches/b.rs"), "check", &[(1, "core1")]),
            unit(core, target("build-script-build", "custom-build", "/ws/core1/build.rs"), "build", &[]),
            unit("registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0", target("serde", "lib", "/r/serde/src/lib.rs"), "check", &[]),
        ]});
        let plan = from_graph(&graph, &metadata);
        let at = |p: &str, c: &str, root: &str| plan.get(&(p.to_string(), c.to_string(), PathBuf::from(root))).map(|u| (u.count, u.externs.iter().cloned().collect::<Vec<_>>()));
        assert_eq!(at("core1", "core1", "/ws/core1/src/lib.rs"), Some((2, vec![])));
        assert_eq!(at("app", "app", "/ws/app/src/main.rs"), Some((2, vec!["core1".to_string()])), "serde is no workspace library");
        assert_eq!(at("core1", "b", "/ws/core1/benches/b.rs"), Some((1, vec!["core1".to_string()])));
        assert_eq!(plan.len(), 3, "no build script, no dependency");
    }
}
