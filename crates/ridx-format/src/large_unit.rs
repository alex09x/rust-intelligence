/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Coordinate exceptional Cargo units without changing the job count of their siblings.
use std::fs::{self, File};
use std::path::{Path, PathBuf};

pub fn lock_path(root: &Path) -> PathBuf {
    root.join("target/ridx/.large-unit.lock")
}

/// A generated feature matrix can produce a multi-megabyte Cargo response file
/// even for metadata alone. Require both signals so long paths alone never throttle
/// a normal crate. The compiler still gets the original arguments, including cfg.
pub fn acquire(root: &Path, manifest_dir: &Path, response: &Path) -> Option<File> {
    let huge = |path: &Path| fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() >= 1024 * 1024);
    if !huge(response) || !huge(&manifest_dir.join("Cargo.toml")) {
        return None;
    }
    // The workspace index directory is owned by the indexer. The lock is advisory:
    // a read-only directory or unsupported filesystem must not break compilation.
    let file = File::options().read(true).write(true).create(true).truncate(false).open(lock_path(root)).ok()?;
    file.lock().ok()?;
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_large_units_contend_and_close_releases_the_lock() {
        let root = std::env::temp_dir().join(format!("ridx-unit-lock-{}", std::process::id()));
        fs::create_dir_all(root.join("target/ridx")).unwrap();
        let manifest = root.join("Cargo.toml");
        let response = root.join("response");
        File::create(&manifest).unwrap().set_len(2 << 20).unwrap();
        File::create(&response).unwrap();
        assert!(acquire(&root, &root, &response).is_none());
        assert!(!lock_path(&root).exists());
        File::create(&response).unwrap().set_len(2 << 20).unwrap();
        let guard = acquire(&root, &root, &response).unwrap();
        let other = File::options().read(true).write(true).open(lock_path(&root)).unwrap();
        assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        File::create(&manifest).unwrap();
        assert!(acquire(&root, &root, &response).is_none());
        drop(guard);
        other.try_lock().unwrap();
        drop(other);
        fs::remove_dir_all(root).unwrap();
    }
}
