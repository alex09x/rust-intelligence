/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What Cargo resolves for the package holding a file (`cargo metadata --no-deps --offline`), read as Cargo reads its
//! manifests, never by matching their lines: the edition, the workspace's root.

use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// By the nearest manifest: the text of every manifest above it, the manifests Cargo's answer read with their text
/// (a workspace's elsewhere, `package.workspace = "../control"`: review of b854363f), and the answer.
type Answers = HashMap<PathBuf, (String, Vec<(PathBuf, String)>, Option<Arc<Value>>)>;

/// The strings of a TOML text, basic (`"a"`) and literal (`'a'`) ones (review of 8c5b025d: `members = ['../m/*']`);
/// an escaped quote ends no basic string.
fn quoted(text: &str) -> Vec<String> {
    let (mut out, mut chars) = (Vec::new(), text.chars());
    while let Some(c) = chars.next() {
        if c == '"' || c == '\'' {
            let mut s = String::new();
            while let Some(d) = chars.next() {
                match d {
                    '\\' if c == '"' => s.extend(chars.next()),
                    d if d == c => break,
                    d => s.push(d),
                }
            }
            out.push(s);
        }
    }
    out
}

/// What Cargo reads of a package: its manifest's text, and the entries of the directories it discovers targets in
/// (`src/main.rs` added makes another target with no manifest changed: review of 8b38fdc2).
fn fingerprint(manifest: &Path) -> String {
    // The entries under `dir`, two levels deep (`src/bin/tool/main.rs` is a target: review of f6ee3aa1).
    fn listing(dir: &Path, depth: u32, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            out.push(format!("{}/{name}", dir.display()));
            if depth > 0 && e.file_type().is_ok_and(|t| t.is_dir()) {
                listing(&e.path(), depth - 1, out);
            }
        }
    }
    let mut out = std::fs::read_to_string(manifest).unwrap_or_default();
    if let Some(dir) = manifest.parent() {
        // The package's own directory (a `build.rs` added is a target), its target directories, and every directory a
        // glob of the manifest reads (`members = ["../members/*"]`: a new member appears there, reviews of 53031a6e
        // and f6ee3aa1).
        let mut names = Vec::new();
        for (sub, depth) in [(".", 0), ("src", 2), ("examples", 1), ("tests", 1), ("benches", 1)] {
            listing(&dir.join(sub), depth, &mut names);
        }
        for glob in quoted(&out).into_iter().filter(|s| s.contains(['*', '?', '['])) {
            let fixed = glob.split(['*', '?', '[']).next().unwrap_or("");
            let base = fixed.rsplit_once('/').map_or("", |(b, _)| b);
            // Every level the pattern walks below its fixed base, one for each later component
            // (`../groups/*/members/*`: review of 8c5b025d); `**` any number of them.
            let below = glob[base.len()..].split('/').filter(|c| !c.is_empty()).count() as u32;
            let depth = if glob.contains("**") { 16 } else { below };
            listing(&dir.join(if base.is_empty() { "." } else { base }), depth, &mut names);
        }
        names.sort();
        out.push('\u{0}');
        out.push_str(&names.join("\u{0}"));
    }
    out
}

/// The manifests an answer of Cargo rests on, its workspace's and every package's, with their fingerprints.
fn read_manifests(v: &Value) -> Vec<(PathBuf, String)> {
    let root = v["workspace_root"].as_str().map(|r| Path::new(r).join("Cargo.toml"));
    let packages = v["packages"].as_array().into_iter().flatten().filter_map(|p| p["manifest_path"].as_str().map(PathBuf::from));
    root.into_iter().chain(packages).map(|m| (m.clone(), fingerprint(&m))).collect()
}

/// One run of `cargo metadata` for `manifest`; `None` where Cargo gives no answer.
fn run(manifest: &Path) -> Option<Value> {
    let out = std::process::Command::new(crate::indexer::cargo::program())
        .args(["metadata", "--format-version", "1", "--no-deps", "--offline", "--manifest-path"])
        .arg(manifest)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let answer = serde_json::from_slice::<Value>(&out.stdout).ok().filter(|_| out.status.success());
    if answer.is_none() {
        // Why, for a failure only some runs see (prod-code #41: an edition 2024 package read as 2021 in CI).
        let why = String::from_utf8_lossy(&out.stderr);
        crate::lsp::logger::log_info(&format!("cargo metadata of {} gave no answer ({}): {}", manifest.display(), out.status, why.trim().lines().last().unwrap_or("")));
    }
    answer
}

/// The edition the manifest itself writes for its package (`edition = "2024"` in `[package]`, or `package.edition` at
/// its top), for when Cargo gives no answer: an inherited one (`edition.workspace = true`) is not known here.
fn declared_edition(manifest: &Path) -> Option<String> {
    let text = std::fs::read_to_string(manifest).ok()?;
    let mut table = String::new();
    // A multiline string's lines are no keys (`description = """ … edition = "2015" … """`: ocr review of the #41 fix).
    let mut open: Option<&str> = None;
    for line in text.lines() {
        if let Some(delim) = open {
            if line.contains(delim) {
                open = None;
            }
            continue;
        }
        // The line up to a comment that is not in a string (`# example """` opens nothing: ocr review of the #41 fix).
        let mut quote: Option<char> = None;
        let end = line
            .char_indices()
            .find(|&(_, c)| match quote {
                Some(q) => {
                    if c == q {
                        quote = None;
                    }
                    false
                }
                None if c == '"' || c == '\'' => {
                    quote = Some(c);
                    false
                }
                None => c == '#',
            })
            .map_or(line.len(), |(i, _)| i);
        let line = line[..end].trim();
        if let Some(delim) = ["\"\"\"", "'''"].into_iter().find(|d| line.matches(d).count() % 2 == 1) {
            open = Some(delim);
            continue;
        }
        // A table named in quotes (`["package"]`) is that table.
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            table = header.split('.').map(|k| k.trim().trim_matches(['"', '\''])).collect::<Vec<_>>().join(".");
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key: String = key.split('.').map(|k| k.trim().trim_matches(['"', '\''])).collect::<Vec<_>>().join(".");
        let full = if table.is_empty() { key } else { format!("{table}.{key}") };
        if full == "package.edition" {
            let value = value.trim().trim_matches(['"', '\'']);
            return (value.len() == 4 && value.bytes().all(|b| b.is_ascii_digit())).then(|| value.to_string());
        }
    }
    None
}

/// `cargo metadata` of the nearest manifest above `file`, cached until the fingerprint of a manifest above the file, or
/// of one the answer rests on, changes; `None` with no manifest, or where Cargo gives no answer (not kept: a member
/// missing now may be there on the next request, review of c5dee55b).
fn metadata(file: &Path, cached: bool) -> Option<Arc<Value>> {
    static CACHE: OnceLock<Mutex<Answers>> = OnceLock::new();
    let manifests: Vec<PathBuf> = file.ancestors().skip(1).map(|d| d.join("Cargo.toml")).filter(|m| m.is_file()).collect();
    let nearest = manifests.first()?.clone();
    let key: String = manifests.iter().map(|m| fingerprint(m)).collect::<Vec<_>>().join("\u{1}");
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    // A destructive answer (`layout`) never comes from the cache: what Cargo discovers cannot all be fingerprinted
    // (review of 8c5b025d).
    if let Some((k, read, v)) = cache.lock().ok()?.get(&nearest).filter(|_| cached) {
        if *k == key && read.iter().all(|(m, fp)| fingerprint(m) == *fp) {
            return v.clone();
        }
    }
    // The manifests an answer rests on are known from a first run; their fingerprints are taken before the run whose
    // answer is kept, so a change after it is seen on the next request, never paired with an older answer (review of
    // 8b38fdc2).
    let first = run(&nearest)?;
    // The snapshot is taken after the first run: Cargo may write `Cargo.lock` beside the manifest on it.
    let key: String = manifests.iter().map(|m| fingerprint(m)).collect::<Vec<_>>().join("\u{1}");
    let read = read_manifests(&first);
    let v = Arc::new(run(&nearest)?);
    // The inputs read again after the kept run must be the snapshot's, the same manifests with the same fingerprints,
    // and the manifests above the file the key's: a change seen during this lookup gives no answer now, not only no
    // cache (review of f6ee3aa1).
    let after = read_manifests(&v);
    let key_after: String = manifests.iter().map(|m| fingerprint(m)).collect::<Vec<_>>().join("\u{1}");
    // A nearer manifest made during the lookup owns the file now (review of 8c5b025d).
    let manifests_after: Vec<PathBuf> = file.ancestors().skip(1).map(|d| d.join("Cargo.toml")).filter(|m| m.is_file()).collect();
    if after != read || key_after != key || manifests_after != manifests {
        return None;
    }
    cache.lock().ok()?.insert(nearest, (key, read, Some(v.clone())));
    Some(v)
}

/// The root files of the targets of the package holding `file` (`src/lib.rs`, `src/main.rs`, ..): where crate-level
/// declarations such as `extern crate` are.
pub(crate) fn target_roots(file: &Path) -> Option<Vec<PathBuf>> {
    let j = metadata(file, true)?;
    let file = ridx_format::canonicalize_best_effort(file);
    let package = j["packages"]
        .as_array()?
        .iter()
        .filter_map(|p| {
            let dir = ridx_format::canonicalize_best_effort(Path::new(p["manifest_path"].as_str()?).parent()?);
            file.starts_with(&dir).then(|| (dir.components().count(), p))
        })
        .max_by_key(|(depth, _)| *depth)?
        .1;
    Some(package["targets"].as_array()?.iter().filter_map(|t| t["src_path"].as_str().map(PathBuf::from)).collect())
}

/// Cargo's kind (`lib`, `bin`, `example`, `test`, `bench`, `custom-build`, ..) and name of the target whose root file
/// is `crate_root`, as the manifest declares it: a binary example is an example, a `[[test]]` at any path has its own
/// name. Targets sharing the root file are told apart by `crate_name`, the crate's (`-` written `_`).
pub(crate) fn target_of(crate_root: &Path, crate_name: &str) -> Option<(String, String)> {
    let j = metadata(crate_root, true)?;
    let crate_root = ridx_format::canonicalize_best_effort(crate_root);
    let targets = j["packages"].as_array()?.iter().flat_map(|p| p["targets"].as_array().into_iter().flatten());
    let rooted: Vec<&Value> = targets.filter(|t| t["src_path"].as_str().is_some_and(|s| ridx_format::canonicalize_best_effort(Path::new(s)) == crate_root)).collect();
    let target = match rooted.as_slice() {
        [one] => *one,
        many => *many.iter().find(|t| t["name"].as_str().is_some_and(|n| n.replace('-', "_") == crate_name))?,
    };
    Some((target["kind"].as_array()?.first()?.as_str()?.to_string(), target["name"].as_str()?.to_string()))
}

/// The edition of the package holding `file`: of the package whose directory holds it most closely.
/// A file Cargo gives no answer for (offline, a broken manifest) is not looked up again on every request: once a
/// manifest above it changes, or 30 s on, for a manifest elsewhere it rests on (`package.workspace`) or a failure that
/// passes (ocr reviews of 497ad33f and 4752ea2d).
pub(crate) fn package_edition(file: &Path) -> Option<String> {
    static FAILED: OnceLock<Mutex<HashMap<PathBuf, (String, std::time::Instant)>>> = OnceLock::new();
    let manifests: Vec<PathBuf> = file.ancestors().skip(1).map(|d| d.join("Cargo.toml")).filter(|m| m.is_file()).collect();
    let nearest = manifests.first()?.clone();
    let key: String = manifests.iter().map(|m| fingerprint(m)).collect::<Vec<_>>().join("\u{1}");
    let failed = FAILED.get_or_init(|| Mutex::new(HashMap::new()));
    // Without Cargo's answer, the edition the nearest manifest writes itself: in prod-code's CI a `cargo metadata` run
    // during the first index now and then gave none, and an edition 2024 package read as 2021 (#41).
    if failed.lock().ok()?.get(&nearest).is_some_and(|(k, at)| *k == key && at.elapsed() < std::time::Duration::from_secs(30)) {
        return declared_edition(&nearest);
    }
    let Some(j) = metadata(file, true) else {
        failed.lock().ok()?.insert(nearest.clone(), (key, std::time::Instant::now()));
        return declared_edition(&nearest);
    };
    failed.lock().ok()?.remove(&nearest);
    let file = ridx_format::canonicalize_best_effort(file);
    j["packages"]
        .as_array()?
        .iter()
        .filter_map(|p| {
            let dir = ridx_format::canonicalize_best_effort(Path::new(p["manifest_path"].as_str()?).parent()?);
            let edition = p["edition"].as_str()?;
            file.starts_with(&dir).then(|| (dir.components().count(), edition.to_string()))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, e)| e)
}

/// The edition that tells which names are keywords in `file`: its package's, the newest where nothing tells it.
pub(crate) fn edition_year(file: &Path) -> u16 {
    package_edition(file).and_then(|edition| edition.parse().ok()).unwrap_or(2024)
}

/// Where the Cargo workspace holding a file keeps its sources, as Cargo resolves them (canonical).
pub(crate) struct Layout {
    pub root: PathBuf,
    pub target_dir: PathBuf,
    /// Every member's directory, outside the root too (`package.workspace = "../control"`).
    pub packages: Vec<PathBuf>,
    /// The directory of every target's root file, a declared hidden one too (`path = ".cases/caller.rs"`).
    pub targets: Vec<PathBuf>,
}

/// The layout of the Cargo workspace holding `file`, `Err` when a manifest is above it and Cargo gives no answer,
/// `Ok(None)` with no manifest at all.
pub(crate) fn layout(file: &Path) -> Result<Option<Layout>, ()> {
    if !file.ancestors().skip(1).any(|d| d.join("Cargo.toml").is_file()) {
        return Ok(None);
    }
    let j = metadata(file, false).ok_or(())?;
    let canon = |s: &str| ridx_format::canonicalize_best_effort(Path::new(s));
    let packages = j["packages"].as_array().ok_or(())?;
    Ok(Some(Layout {
        root: j["workspace_root"].as_str().map(canon).ok_or(())?,
        target_dir: j["target_directory"].as_str().map(canon).ok_or(())?,
        packages: packages.iter().filter_map(|p| p["manifest_path"].as_str().and_then(|m| canon(m).parent().map(Path::to_path_buf))).collect(),
        targets: packages
            .iter()
            .flat_map(|p| p["targets"].as_array().into_iter().flatten())
            .filter_map(|t| t["src_path"].as_str().and_then(|s| canon(s).parent().map(Path::to_path_buf)))
            .collect(),
    }))
}

#[cfg(test)]
#[path = "tests/cargo_meta_tests.rs"]
mod tests;
