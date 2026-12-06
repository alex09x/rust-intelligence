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

/// A name beside `path` for its next content: hidden, unique within this process, with no `.ridx` or `.json` extension
/// for a scan of the directory to take it for a shard or a sidecar.
fn temporary_beside(path: &Path) -> Option<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name()?.to_string_lossy();
    Some(path.with_file_name(format!(".{name}.tmp.{}.{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))))
}

/// Puts a copy of `src` at `dst` by renaming a fresh copy over it: whoever has `dst` open or mapped keeps the bytes it had.
pub(crate) fn copy_replacing(src: &Path, dst: &Path) -> io::Result<()> {
    let tmp = temporary_beside(dst).ok_or_else(|| io::Error::other(format!("no file name in {}", dst.display())))?;
    let done = fs::copy(src, &tmp).and_then(|_| fs::rename(&tmp, dst));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

/// Writes `bytes` to `path` by renaming a fresh file over it, the same way: a reader never sees half of it.
pub(crate) fn write_replacing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = temporary_beside(path).ok_or_else(|| io::Error::other(format!("no file name in {}", path.display())))?;
    let done = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, path));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}
