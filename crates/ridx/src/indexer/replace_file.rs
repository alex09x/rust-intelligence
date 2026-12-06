/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Files of a published index are replaced, never rewritten in place. A server reads the shards of the active variant
//! through `mmap`, and `fs::copy` onto an existing file truncates that very file (on macOS, after `fclonefileat` gives
//! `EEXIST`, the destination is opened with `O_TRUNC`): a read of the mapped pages past the new end is `SIGBUS`. The
//! owner's Zed lost its server for BTCR that way while a reindex seeded shards into the variant it was reading.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The next content of a file, written beside it and not yet in its place: `commit` renames it over the file, and
/// dropped uncommitted it is removed. The name is hidden and has no `.ridx` or `.json` extension, so a scan of the
/// directory never takes it for a shard or a sidecar (`is_sidecar`).
pub(crate) struct Staged {
    tmp: PathBuf,
    dst: PathBuf,
    committed: bool,
}

impl Staged {
    fn beside(dst: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = dst.file_name().ok_or_else(|| io::Error::other(format!("no file name in {}", dst.display())))?.to_string_lossy();
        let tmp = dst.with_file_name(format!(".{name}.tmp.{}.{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        Ok(Self { tmp, dst: dst.to_path_buf(), committed: false })
    }

    /// A copy of `src`, to replace `dst`.
    pub(crate) fn copy(src: &Path, dst: &Path) -> io::Result<Self> {
        let staged = Self::beside(dst)?;
        fs::copy(src, &staged.tmp)?;
        Ok(staged)
    }

    /// `bytes`, to replace `path`.
    pub(crate) fn write(path: &Path, bytes: &[u8]) -> io::Result<Self> {
        let staged = Self::beside(path)?;
        fs::write(&staged.tmp, bytes)?;
        Ok(staged)
    }

    /// Puts the new content in place: whoever has the file before open or mapped keeps the bytes it had.
    pub(crate) fn commit(mut self) -> io::Result<()> {
        fs::rename(&self.tmp, &self.dst)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.tmp);
        }
    }
}

/// Puts a copy of `src` at `dst` by renaming a fresh copy over it.
pub(crate) fn copy_replacing(src: &Path, dst: &Path) -> io::Result<()> {
    Staged::copy(src, dst)?.commit()
}

/// Writes `bytes` to `path` by renaming a fresh file over it: a reader never sees half of it.
pub(crate) fn write_replacing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    Staged::write(path, bytes)?.commit()
}

/// Whether `path` names a sidecar as published: `*.json`, and not the hidden name of one being written (review of PR
/// #23: a run stopped between writing and renaming leaves that file behind).
pub(crate) fn is_sidecar(path: &Path) -> bool {
    path.extension().is_some_and(|x| x == "json") && !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))
}
