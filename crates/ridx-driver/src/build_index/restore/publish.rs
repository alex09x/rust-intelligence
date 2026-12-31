/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Don't leave a partial hit in the staging folder or among the live records.

use super::Trial;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

struct Pending {
    files: Vec<PathBuf>,
}

impl Pending {
    fn put(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let (directory, file) = (path.parent().unwrap(), path.file_name().unwrap().to_string_lossy());
        let tmp = directory.join(format!(".{file}.ridx-{}", std::process::id()));
        let mut out = fs::File::create_new(&tmp)?;
        let result = out.write_all(bytes).and_then(|()| fs::hard_link(&tmp, path));
        drop(out);
        let _ = fs::remove_file(tmp);
        result?;
        self.files.push(path.to_path_buf());
        Ok(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        for path in self.files.iter().rev() {
            let _ = fs::remove_file(path);
        }
    }
}

impl Trial {
    pub(super) fn publish(&self, stable: u64, sidecar: &serde_json::Value, info: &str, metadata: &[u8]) -> Option<()> {
        fs::create_dir_all(&self.deps).ok()?;
        let mut pending = Pending { files: Vec::new() };
        let record = serde_json::to_vec_pretty(sidecar).ok()?;
        pending.put(&self.dep_info(), info.as_bytes()).ok()?;
        pending.put(&self.metadata(), metadata).ok()?;
        pending.put(&self.sidecar(), &record).ok()?;
        pending.put(&self.deps.join(format!("{}_{stable:016x}.json", self.name)), &record).ok()?;
        // Multiple versions of a dependency can have the same short name.
        let bare = self.deps.join(format!("{}.json", self.name));
        if let Err(e) = pending.put(&bare, &record) {
            if e.kind() != io::ErrorKind::AlreadyExists || !bare.is_file() {
                return None;
            }
        }
        pending.files.clear();
        Some(())
    }
}
