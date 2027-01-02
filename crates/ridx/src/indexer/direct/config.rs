/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Build configuration verification and untracked file detection for direct fast-path indexing.

use crate::indexer::types::IndexOptions;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Computes FNV-1a 64-bit content hashes of workspace configuration files (Cargo.toml, Cargo.lock, build.rs, .cargo/config*).
pub fn compute_workspace_config_hashes(work_dir: &Path) -> HashMap<String, u64> {
    let mut hashes = HashMap::new();
    let root_files = ["Cargo.toml", "Cargo.lock", "rust-toolchain", "rust-toolchain.toml", ".cargo/config", ".cargo/config.toml"];
    for rel in &root_files {
        let p = work_dir.join(rel);
        if p.is_file() {
            if let Ok(bytes) = fs::read(&p) {
                hashes.insert(rel.to_string(), ridx_format::fnv1a_64(&bytes));
            }
        }
    }

    // Discover member Cargo.toml and build.rs files across the workspace
    let mut stack = vec![work_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let fname = entry.file_name();
                let fname_str = fname.to_string_lossy();
                if p.is_dir() {
                    if fname_str == "target" || fname_str == ".git" || fname_str == ".cargo" {
                        continue;
                    }
                    stack.push(p);
                } else if fname_str == "Cargo.toml" || fname_str == "build.rs" {
                    if let Ok(rel) = p.strip_prefix(work_dir) {
                        // One spelling on every platform (`crates/sub/Cargo.toml`, not `crates\sub\Cargo.toml`).
                        let rel_str = rel.to_string_lossy().replace('\\', "/");
                        if let Ok(bytes) = fs::read(&p) {
                            hashes.insert(rel_str, ridx_format::fnv1a_64(&bytes));
                        }
                    }
                }
            }
        }
    }

    hashes
}

/// Whether the files of `before` are still the same. The run itself can have written the `Cargo.lock`.
pub fn is_same_but_for_lock(before: &HashMap<String, u64>, now: &HashMap<String, u64>) -> bool {
    let all = |of: &HashMap<String, u64>| of.iter().filter(|(file, _)| *file != "Cargo.lock").map(|(file, hash)| (file.clone(), *hash)).collect::<HashMap<_, _>>();
    all(before) == all(now)
}

/// Checks if any build configuration files or build options were modified since the last index.
/// Returns Some(manifest_mtime) if configuration is unchanged, or None to fall back to Cargo.
pub fn verify_build_config_unchanged(work_dir: &Path, base_out_dir: &Path, opts: &IndexOptions) -> Option<SystemTime> {
    let manifest_file = base_out_dir.join("ridx_manifest.json");
    let manifest_mtime = fs::metadata(&manifest_file).ok().and_then(|m| m.modified().ok())?;

    let manifest_bytes = match fs::read(&manifest_file) {
        Ok(b) => b,
        Err(_) => {
            eprintln!("[ridx-direct] fallback to Cargo: cannot read ridx_manifest.json");
            return None;
        }
    };
    let val: serde_json::Value = match serde_json::from_slice(&manifest_bytes) {
        Ok(v) => v,
        Err(_) => {
            eprintln!("[ridx-direct] fallback to Cargo: corrupted ridx_manifest.json");
            return None;
        }
    };

    // Check build options match previously published manifest
    let p_feat = val.get("features").and_then(|v| v.as_str());
    let p_nodef = val.get("no_default_features").and_then(|v| v.as_bool()).unwrap_or(false);
    let p_allfeat = val.get("all_features").and_then(|v| v.as_bool()).unwrap_or(false);
    // As given: a target of `.cargo/config` read as an option changed, and sent every run to Cargo.
    let p_target = crate::indexer::manifest::requested_target(val["requested_target"].as_str(), val["target"].as_str(), work_dir);
    let p_pkg = val.get("package_filter").and_then(|v| v.as_str());

    if opts.features.as_deref() != p_feat || opts.no_default_features != p_nodef || opts.all_features != p_allfeat || opts.target != p_target || opts.package.as_deref() != p_pkg {
        eprintln!("[ridx-direct] fallback to Cargo: build options (features/target/package) changed");
        return None;
    }

    let current_hashes = compute_workspace_config_hashes(work_dir);

    // If config_hashes is recorded in manifest, verify hash equality
    if let Some(recorded_obj) = val.get("config_hashes").and_then(|v| v.as_object()) {
        let mut recorded_hashes: HashMap<String, u64> = HashMap::new();
        for (k, v) in recorded_obj {
            if let Some(h) = v.as_u64() {
                recorded_hashes.insert(k.clone(), h);
            }
        }

        if current_hashes != recorded_hashes {
            eprintln!("[ridx-direct] fallback to Cargo: build configuration files (Cargo.toml/Cargo.lock/build.rs) changed");
            return None;
        }
    } else {
        // Fallback for legacy manifests without config_hashes: check mtime
        let config_files = [
            work_dir.join("Cargo.toml"),
            work_dir.join("Cargo.lock"),
            work_dir.join("rust-toolchain"),
            work_dir.join("rust-toolchain.toml"),
            work_dir.join(".cargo/config"),
            work_dir.join(".cargo/config.toml"),
        ];
        for cf in &config_files {
            if cf.is_file() {
                if let Ok(meta) = fs::metadata(cf) {
                    if let Ok(mtime) = meta.modified() {
                        if mtime > manifest_mtime {
                            eprintln!("[ridx-direct] fallback to Cargo: config file mtime newer than manifest: {}", cf.display());
                            return None;
                        }
                    }
                }
            }
        }
    }

    Some(manifest_mtime)
}

/// Recursively checks if any `.rs` file in crate root (src, tests, benches, examples, build.rs) is not in `tracked`.
/// Distinguishes existing platform/feature-conditional files (whose mtime <= manifest_mtime) from newly added untracked files.
/// Returns true if an untracked `.rs` file was found (triggering fallback to Cargo).
pub fn has_untracked_rs_files(crate_dir: &Path, tracked: &HashSet<String>, manifest_mtime: SystemTime) -> bool {
    untracked_rs_files(crate_dir, tracked, manifest_mtime, None).new.is_some()
}

/// The `.rs` files under `dir`, by the paths walked, into the directories `enter` takes (by name), directory symlinks
/// followed. Each alias of a directory is walked as its own path; only a directory that is one of its own ancestors is
/// not walked again, so a symlink back up does not walk forever (review of PR #31).
pub(crate) fn rs_files_under(dir: &Path, enter: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), vec![canonical(dir)])];
    while let Some((d, ancestors)) = stack.pop() {
        for entry in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = entry.path();
            if p.is_dir() {
                let c = canonical(&p);
                if enter(&p) && !ancestors.contains(&c) {
                    let mut chain = ancestors.clone();
                    chain.push(c);
                    stack.push((p, chain));
                }
            } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
                out.push(p);
            }
        }
    }
    out
}

/// The untracked `.rs` files of a crate's target directories (src, tests, benches, examples, build.rs).
#[derive(Default)]
pub struct Untracked {
    /// The first one new since the published index: Cargo may build it as a new target, so it goes to Cargo.
    pub new: Option<PathBuf>,
    /// The ones known to be no unit's, by the path walked (a new symlink to a known file is not known): no unit
    /// compiles them in this configuration (a module under `#[cfg(target_os = "linux")]` on macOS).
    pub known: Vec<String>,
}

/// [`has_untracked_rs_files`], with `known_before` the list of files found untracked at an index (see
/// [`super::untracked`]). With a list, a file is known only by it, and any other untracked file is new: one made while
/// a check ran is older than the manifest the check publishes, yet the check may not have seen it. Without a list, a
/// file not modified after `manifest_mtime` is known. A known file edited since is still compiled by no unit: what
/// would bring it in (a `mod` declaration, a `cfg`, a feature) is an edit of a tracked file or of the build
/// configuration, which is seen as such. Each save of a module that only builds on Linux, edited on macOS, went to
/// Cargo (10 to 15 s), and Cargo left it out again.
pub fn untracked_rs_files(crate_dir: &Path, tracked: &HashSet<String>, manifest_mtime: SystemTime, known_before: Option<&HashSet<String>>) -> Untracked {
    let mut files = vec![crate_dir.join("build.rs")];
    files.extend(rs_files_of(crate_dir));
    classify(files, Some(crate_dir), tracked, manifest_mtime, known_before)
}

/// The `.rs` files in the directories of the package in `crate_dir` where Cargo looks for targets.
pub(super) fn rs_files_of(crate_dir: &Path) -> Vec<PathBuf> {
    ["src", "tests", "benches", "examples"].iter().flat_map(|sub| rs_files_under(&crate_dir.join(sub), |_| true)).collect()
}

/// Of `files`, the untracked ones, as [`untracked_rs_files`] tells them (relative paths of `crate_dir` count as
/// tracked too).
pub(crate) fn classify(files: Vec<PathBuf>, crate_dir: Option<&Path>, tracked: &HashSet<String>, manifest_mtime: SystemTime, known_before: Option<&HashSet<String>>) -> Untracked {
    let mut found = Untracked::default();
    for p in files.into_iter().filter(|p| p.is_file()) {
        let p_str = p.display().to_string();
        let canon_str = p.canonicalize().map(|cp| cp.display().to_string()).unwrap_or_else(|_| p_str.clone());
        let rel_str = crate_dir.and_then(|d| p.strip_prefix(d).ok()).map(|r| r.display().to_string());
        if tracked.contains(&p_str) || tracked.contains(&canon_str) || rel_str.is_some_and(|r| tracked.contains(&r)) {
            continue;
        }
        // Without a list: on disk before the published index was made, it was left out by a `cfg` (`#[cfg(windows)]`,
        // a feature), and only a file created or modified since is new. A symlink's own time: a new link to an old file
        // is new.
        let known = match known_before {
            Some(list) => list.contains(&p_str),
            None => fs::symlink_metadata(&p).and_then(|m| m.modified()).is_ok_and(|mtime| mtime <= manifest_mtime),
        };
        if known {
            found.known.push(p_str);
        } else if found.new.is_none() {
            eprintln!("[ridx-direct] fallback to Cargo: untracked .rs file found: {}", p.display());
            found.new = Some(p);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_workspace_config_hashes_detects_changes() {
        let tmp = std::env::temp_dir().join(format!("ridx_cfg_hash_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        fs::write(tmp.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(tmp.join("Cargo.lock"), "version = 3\n").unwrap();
        let sub = tmp.join("crates").join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("Cargo.toml"), "[package]\nname = \"sub\"\n").unwrap();
        fs::write(sub.join("build.rs"), "fn main() {}\n").unwrap();

        let hashes1 = compute_workspace_config_hashes(&tmp);
        assert!(hashes1.contains_key("Cargo.toml"));
        assert!(hashes1.contains_key("Cargo.lock"));
        assert!(hashes1.contains_key("crates/sub/Cargo.toml"));
        assert!(hashes1.contains_key("crates/sub/build.rs"));

        // Mutate sub/build.rs
        fs::write(sub.join("build.rs"), "fn main() { println!(\"changed\"); }\n").unwrap();
        let hashes2 = compute_workspace_config_hashes(&tmp);
        assert_ne!(hashes1.get("crates/sub/build.rs"), hashes2.get("crates/sub/build.rs"));
        assert_ne!(hashes1, hashes2);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_has_untracked_rs_files_in_multiple_target_dirs() {
        let tmp = std::env::temp_dir().join(format!("ridx_untracked_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("src")).unwrap();
        fs::create_dir_all(tmp.join("tests")).unwrap();
        fs::create_dir_all(tmp.join("examples")).unwrap();
        fs::create_dir_all(tmp.join("benches")).unwrap();

        let lib_rs = tmp.join("src/lib.rs");
        let test_rs = tmp.join("tests/test1.rs");
        let ex_rs = tmp.join("examples/ex1.rs");
        let bench_rs = tmp.join("benches/b1.rs");
        let build_rs = tmp.join("build.rs");

        fs::write(&lib_rs, "pub fn f() {}\n").unwrap();
        fs::write(&test_rs, "fn t() {}\n").unwrap();
        fs::write(&ex_rs, "fn main() {}\n").unwrap();
        fs::write(&bench_rs, "fn b() {}\n").unwrap();
        fs::write(&build_rs, "fn main() {}\n").unwrap();

        let mut tracked = HashSet::new();
        tracked.insert(lib_rs.display().to_string());
        tracked.insert(test_rs.display().to_string());
        tracked.insert(ex_rs.display().to_string());
        tracked.insert(bench_rs.display().to_string());
        tracked.insert(build_rs.display().to_string());

        let manifest_mtime = SystemTime::now();

        // When all files are tracked, returns false
        assert!(!has_untracked_rs_files(&tmp, &tracked, manifest_mtime));

        // Untracked file created before manifest_mtime is treated as cfg-conditional
        let cfg_file = tmp.join("src/cfg_excluded.rs");
        fs::write(&cfg_file, "fn cfg_only() {}\n").unwrap();
        // If mtime <= manifest_mtime, it does not trigger fallback
        assert!(!has_untracked_rs_files(&tmp, &tracked, SystemTime::now()));
        fs::remove_file(&cfg_file).unwrap();

        // Untracked file created after manifest_mtime triggers fallback
        std::thread::sleep(std::time::Duration::from_millis(20));
        let untracked_test = tmp.join("tests/new_test.rs");
        fs::write(&untracked_test, "fn new() {}\n").unwrap();
        assert!(has_untracked_rs_files(&tmp, &tracked, manifest_mtime));
        fs::remove_file(&untracked_test).unwrap();

        // Untracked file in examples/ triggers fallback
        let untracked_ex = tmp.join("examples/new_ex.rs");
        fs::write(&untracked_ex, "fn new_ex() {}\n").unwrap();
        assert!(has_untracked_rs_files(&tmp, &tracked, manifest_mtime));
        fs::remove_file(&untracked_ex).unwrap();

        let _ = fs::remove_dir_all(&tmp);
    }
}
