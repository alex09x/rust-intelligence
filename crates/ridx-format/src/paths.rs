/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Path spellings shared by the shard reader and the workspace layer: the lexical form of a path
//! as rustc, cargo and the driver may spell it, without touching the filesystem.

use std::path::{Path, PathBuf};

/// Normalizes a path by removing redundant `.` and resolving `..` components lexically. A `..`
/// after a normal component removes it; a leading `..` of a relative path is kept, a `..` right
/// after the root of an absolute path is dropped. Symlinks are not consulted: callers that need
/// filesystem identity resolve the path first.
pub fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut components = Vec::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if let Some(Component::Normal(_)) = components.last() {
                    components.pop();
                } else if !components.iter().any(|comp| matches!(comp, Component::RootDir | Component::Prefix(_))) {
                    components.push(c);
                }
            }
            _ => components.push(c),
        }
    }
    components.into_iter().collect()
}

/// Canonicalizes `path`, falling back to canonicalizing its deepest existing ancestor and
/// appending any non-existent suffix components normalized via [`normalize_path`].
pub fn canonicalize_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    for ancestor in path.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        if let Ok(canon_ancestor) = std::fs::canonicalize(ancestor) {
            if let Ok(tail) = path.strip_prefix(ancestor) {
                return normalize_path(&canon_ancestor.join(tail));
            }
        }
    }
    normalize_path(path)
}

/// `path`, one without links, as everything else writes it. Windows starts such a path with `\\?\`, which one with a drive does not need.
pub fn without_verbatim_prefix(path: &Path) -> &Path {
    let after = path.to_str().and_then(|path| path.strip_prefix(r"\\?\"));
    after.filter(|after| after.as_bytes().get(1) == Some(&b':')).map_or(path, Path::new)
}

/// [`canonicalize_best_effort`], remembered per path: lookups run per shard on every request, and a
/// directory's links do not change while the server runs (a later file under it resolves the same way).
pub fn canonicalize_cached(path: &Path) -> PathBuf {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static MEMO: OnceLock<Mutex<HashMap<PathBuf, PathBuf>>> = OnceLock::new();
    let memo = MEMO.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = memo.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
        return hit.clone();
    }
    let canon = canonicalize_best_effort(path);
    let mut m = memo.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() >= 16_384 {
        m.clear();
    }
    m.insert(path.to_path_buf(), canon.clone());
    canon
}

/// [`std::fs::canonicalize`], a resolution remembered per path like [`canonicalize_cached`], and `None` for a path that
/// does not resolve (a missing file or directory on the way), so that a caller can tell a resolution from a lexical
/// reading. A miss is not remembered: the path may appear later.
pub fn resolve_cached(path: &Path) -> Option<PathBuf> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static MEMO: OnceLock<Mutex<HashMap<PathBuf, PathBuf>>> = OnceLock::new();
    let memo = MEMO.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = memo.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
        return Some(hit.clone());
    }
    let resolved = std::fs::canonicalize(path).ok()?;
    let mut m = memo.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() >= 16_384 {
        m.clear();
    }
    m.insert(path.to_path_buf(), resolved.clone());
    Some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_with_a_drive_needs_no_prefix() {
        for (path, plain) in [(r"\\?\C:\a\lib.rs", r"C:\a\lib.rs"), (r"C:\a\lib.rs", r"C:\a\lib.rs"), (r"\\?\UNC\host\a", r"\\?\UNC\host\a"), ("/a/lib.rs", "/a/lib.rs")] {
            assert_eq!(without_verbatim_prefix(Path::new(path)), Path::new(plain), "{path}");
        }
    }

    #[test]
    fn canonicalize_best_effort_resolves_symlink_prefix_for_missing_descendant() {
        let dir = std::env::temp_dir().join(format!("ridx_paths_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let real_sub = dir.join("real");
        std::fs::create_dir_all(&real_sub).unwrap();

        #[cfg(unix)]
        {
            let link_sub = dir.join("link");
            std::os::unix::fs::symlink(&real_sub, &link_sub).unwrap();

            let expected = std::fs::canonicalize(&real_sub).unwrap().join("missing/leaf.rs");
            let via_link = canonicalize_best_effort(&link_sub.join("missing/./sub/../leaf.rs"));
            assert_eq!(via_link, expected);

            // Relative path without existing prefix keeps lexical form.
            assert_eq!(canonicalize_best_effort(Path::new("no_such_dir/a/../b.rs")), PathBuf::from("no_such_dir/b.rs"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
