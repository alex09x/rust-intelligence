/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Diagnostics of a file compiled into several targets: a module two binaries declare, one of them through `#[path]`.
//! rustc reports each target on its own, and what holds in one need not in another: an item only one binary uses is
//! `dead_code` in the other. A diagnostic that a target compiling the file does not report names the targets that do,
//! as `cargo check` heads their warnings (issue #17): "trait `Shape` is never used (in bin `other`)".

use crate::indexer::session_report::ReportUnit;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A target as diagnostics name it: its crate root file (canonical) and its label. Targets sharing a root file (a
/// library and a `[[test]]` declared at its path) differ by label; a library and its unit tests are the one target.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Target {
    pub root: PathBuf,
    pub label: String,
}

impl Target {
    /// The target of a message or an artifact of Cargo's JSON (its `"target"`).
    pub(crate) fn of_cargo(target: &Value) -> Option<Target> {
        let root = ridx_format::canonicalize_best_effort(Path::new(target["src_path"].as_str()?));
        let kind = target["kind"].as_array().and_then(|k| k.first()).and_then(Value::as_str)?;
        Some(Target { root, label: label(kind, target["name"].as_str()?) })
    }

    /// The target of a unit a session compiled, as its package's manifest declares it (`cargo metadata`); `None` where
    /// Cargo gives no answer or no target has the unit's root and crate name.
    pub(crate) fn of_unit(unit: &ReportUnit) -> Option<Target> {
        let (kind, name) = crate::lsp::editing::cargo_meta::target_of(&unit.root, &unit.crate_name)?;
        Some(Target { root: unit.root.clone(), label: label(&kind, &name) })
    }
}

/// How a target of Cargo's `kind` (`bin`, `lib`, `rlib`, `proc-macro`, `test`, `example`, `bench`, `custom-build`)
/// named `name` is named, as Cargo heads its warnings: `bin `other``.
fn label(kind: &str, name: &str) -> String {
    match kind {
        "bin" | "test" | "example" | "bench" => format!("{kind} `{name}`"),
        "custom-build" => "build script".to_string(),
        _ => format!("lib `{name}`"),
    }
}

/// A diagnostic of a file, the targets reporting it, and whether one reporting it is not told.
struct Reported {
    diag: Value,
    by: Vec<Target>,
    by_untold: bool,
}

/// The diagnostics of one check by file, each once with the targets reporting it, and the files each target compiled.
#[derive(Default)]
pub(crate) struct ByTarget {
    files: HashMap<PathBuf, Vec<Reported>>,
    index: HashMap<(PathBuf, String), usize>,
    compiled: HashMap<Target, HashSet<PathBuf>>,
}

impl ByTarget {
    /// `diag` of `file` (canonical) as `target` reports it (`None`: a target not told). Reported again, by the same
    /// target (a library and its unit tests) or another, it is the one diagnostic.
    pub(crate) fn add(&mut self, target: Option<&Target>, file: PathBuf, diag: Value) {
        let key = (file.clone(), format!("{}|{}|{}", diag["range"], diag["severity"], diag["message"]));
        let diags = self.files.entry(file).or_default();
        let at = *self.index.entry(key).or_insert_with(|| {
            diags.push(Reported { diag, by: Vec::new(), by_untold: false });
            diags.len() - 1
        });
        let reported = &mut diags[at];
        match target {
            Some(t) if !reported.by.contains(t) => reported.by.push(t.clone()),
            Some(_) => {}
            None => reported.by_untold = true,
        }
    }

    /// The sources (canonical) `target` compiled to the end: it reported every diagnostic it has in them.
    pub(crate) fn compiled(&mut self, target: &Target, sources: impl IntoIterator<Item = PathBuf>) {
        self.compiled.entry(target.clone()).or_default().extend(sources);
    }

    /// The diagnostics by file, in the order first reported. One that a target known to have compiled the file does
    /// not report names the targets that do (each reported on the file, so compiles it, whatever else is known of
    /// it). A target whose sources are not known shows nothing missing, and a report whose target is not told names
    /// nothing: the targets it holds in are not all known.
    pub(crate) fn finish(self) -> HashMap<PathBuf, Vec<Value>> {
        let compiled = self.compiled;
        let mut out = HashMap::with_capacity(self.files.len());
        for (file, diags) in self.files {
            let compiling: Vec<&Target> = compiled.iter().filter(|(_, sources)| sources.contains(&file)).map(|(target, _)| target).collect();
            let diags = diags
                .into_iter()
                .map(|mut r| {
                    let missing = compiling.iter().any(|target| !r.by.contains(target));
                    if missing && !r.by.is_empty() && !r.by_untold {
                        name_targets(&mut r.diag, &r.by);
                    }
                    r.diag
                })
                .collect();
            out.insert(file, diags);
        }
        out
    }
}

/// Ends the first line of `diag`'s message with the targets it holds in: "(in bin `other`)".
fn name_targets(diag: &mut Value, targets: &[Target]) {
    let mut labels: Vec<&str> = targets.iter().map(|t| t.label.as_str()).collect();
    labels.sort_unstable();
    labels.dedup();
    let message = diag["message"].as_str().unwrap_or_default();
    let end = message.find('\n').unwrap_or(message.len());
    diag["message"] = Value::String(format!("{} (in {}){}", &message[..end], labels.join(", "), &message[end..]));
}

/// The sources listed by the dep-info file rustc wrote beside a check's metadata `artifact` (`deps/libname-hash.rmeta`
/// has `deps/name-hash.d`), canonical; one relative to `cwd`, where Cargo ran rustc. Each source is a rule of its own,
/// `src/b.rs:`, with a space escaped `\ `.
pub(crate) fn dep_info_sources(artifact: &Path, cwd: &Path) -> Option<Vec<PathBuf>> {
    let stem = artifact.file_stem()?.to_str()?;
    let dir = artifact.parent()?;
    let text = [stem.strip_prefix("lib").unwrap_or(stem), stem].iter().find_map(|s| std::fs::read_to_string(dir.join(format!("{s}.d"))).ok())?;
    let sources = text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.strip_suffix(':')).map(|source| {
        let source = PathBuf::from(source.replace("\\ ", " "));
        ridx_format::canonicalize_best_effort(&if source.is_absolute() { source } else { cwd.join(source) })
    });
    Some(sources.collect())
}

#[cfg(test)]
#[path = "diag_targets_tests.rs"]
mod tests;
