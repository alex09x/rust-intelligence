/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A note of each crate for as long as it is being compiled. One that does not compile, or that the compiler crashes on, keeps it,
//! and `ridx index` tells by these notes why a target has no index.

use std::fs;
use std::path::{Path, PathBuf};

use crate::stand_in::value_of;

/// The file of the note, when a run of the builder asks for it.
pub(crate) struct Note(Option<PathBuf>);

impl Note {
    /// Notes the crate that `args` compile, of the package in `manifest_dir`.
    pub(crate) fn of(args: &[String], manifest_dir: Option<&Path>) -> Self {
        let dir = std::env::var_os(ridx_format::FAILED_ENV).filter(|dir| !dir.is_empty());
        Self(dir.and_then(|dir| Self::write(Path::new(&dir), args, manifest_dir)))
    }

    /// It has what the record of an index says of the crate too.
    fn write(dir: &Path, args: &[String], manifest_dir: Option<&Path>) -> Option<PathBuf> {
        let name = value_of(args, "--crate-name")?;
        let note = serde_json::json!({
            "name": name,
            "target_kind": crate::metadata::determine_target_kind(args).as_str(),
            "source_root": manifest_dir.map(|dir| dir.display().to_string()),
            "compiler_args": args,
        });
        let file = dir.join(format!("{name}-{}.json", std::process::id()));
        fs::write(&file, note.to_string()).ok()?;
        Some(file)
    }

    /// Takes it away when the crate compiled.
    pub(crate) fn settle(self, compiled: Result<(), ()>) -> Result<(), ()> {
        if let (Ok(()), Some(file)) = (&compiled, self.0) {
            let _ = fs::remove_file(file);
        }
        compiled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crate_that_does_not_compile_keeps_its_note() {
        let dir = std::env::temp_dir().join(format!("ridx_failed_notes_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let args = ["ridx-driver", "--crate-name", "my_app", "--test", "app/src/lib.rs"].map(str::to_string);
        let of = |args: &[String]| Note(Note::write(&dir, args, Some(Path::new("/ws/app"))));
        let left = || Vec::from_iter(fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().path()));
        assert_eq!(of(&args[..1]).settle(Err(())), Err(()));
        assert!(left().is_empty(), "no crate");
        let note = of(&args);
        assert_eq!(left().len(), 1);
        assert_eq!(note.settle(Ok(())), Ok(()));
        assert!(left().is_empty(), "it compiled");
        assert_eq!(of(&args).settle(Err(())), Err(()));
        let note: serde_json::Value = serde_json::from_slice(&fs::read(&left()[0]).unwrap()).unwrap();
        assert_eq!((&note["name"], &note["target_kind"], &note["source_root"]), (&"my_app".into(), &"test".into(), &"/ws/app".into()));
        assert_eq!(note["compiler_args"][4], "app/src/lib.rs");
        let _ = fs::remove_dir_all(&dir);
    }
}
