/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The path of a directory that moved, where texts name it: a generated file includes another by its full path, a build
//! script passes one on in a variable.

use std::path::Path;

/// The old path in each spelling a text can have, with the new one in the same spelling.
pub(super) struct MovedPath(Vec<(String, String)>);

impl MovedPath {
    pub(super) fn new(from: &Path, to: &Path) -> Self {
        let to = to.to_string_lossy().into_owned();
        let mut spellings = Vec::new();
        for from in [Some(from.to_path_buf()), from.canonicalize().ok()].into_iter().flatten() {
            let Some(from) = from.to_str() else { continue };
            spellings.push((from.to_string(), to.clone()));
            if cfg!(windows) {
                spellings.push((from.replace('\\', "\\\\"), to.replace('\\', "\\\\")));
                spellings.push((from.replace('\\', "/"), to.replace('\\', "/")));
            }
        }
        // `/private/tmp/x` holds `/tmp/x`.
        spellings.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
        spellings.dedup();
        Self(spellings)
    }

    /// `text` with the new path wherever it names the old one; `None` when it does not.
    pub(super) fn replaced(&self, text: &str) -> Option<String> {
        self.0.iter().fold(None, |done: Option<String>, (from, to)| replace_path(done.as_deref().unwrap_or(text), from, to).or(done))
    }
}

/// `text` with `to` for each `from` that ends there or goes on with a file in it (`/x/out/a.rs`, never `/x/output`).
/// What is before it does not count: a path follows a flag (`-I/x/out`), and the one that goes is absolute, in a directory of its
/// build alone.
fn replace_path(text: &str, from: &str, to: &str) -> Option<String> {
    let (mut done, mut rest, mut found) = (String::new(), text, false);
    while let Some(at) = rest.find(from) {
        let after = &rest[at + from.len()..];
        let ends = !after.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));
        done.push_str(&rest[..at]);
        done.push_str(if ends { to } else { from });
        found |= ends;
        rest = after;
    }
    found.then(|| done + rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_path_is_replaced_where_it_ends() {
        let moved = MovedPath::new(Path::new("/gone/out"), Path::new("/kept/x/out"));
        let replaced = |text: &str| moved.replaced(text);
        assert_eq!(replaced("include!(\"/gone/out/a.rs\"); // \"/gone/out\"").as_deref(), Some("include!(\"/kept/x/out/a.rs\"); // \"/kept/x/out\""));
        assert_eq!(replaced("native=/gone/out").as_deref(), Some("native=/kept/x/out"));
        assert_eq!(replaced("-I/gone/out/include -L/gone/out").as_deref(), Some("-I/kept/x/out/include -L/kept/x/out"));
        assert_eq!(replaced("/gone/output /gone/out-2 /gone/out.d"), None);
        assert_eq!(replaced("/gone/output:/gone/out").as_deref(), Some("/gone/output:/kept/x/out"));
        assert_eq!(replaced("nothing of it"), None);
    }

    #[cfg(unix)]
    #[test]
    fn test_a_path_through_a_link_is_replaced_in_both_spellings() {
        let dir = std::env::temp_dir().canonicalize().unwrap().join(format!("ridx_moved_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("real/out")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        let moved = MovedPath::new(&dir.join("link/out"), Path::new("/kept"));
        let text = format!("{0}/link/out/a {0}/real/out/b", dir.display());
        assert_eq!(moved.replaced(&text).as_deref(), Some("/kept/a /kept/b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_a_windows_path_is_replaced_in_each_spelling() {
        let moved = MovedPath::new(Path::new(r"C:\gone\out"), Path::new(r"D:\kept"));
        assert_eq!(moved.replaced(r#""C:\\gone\\out\\a.rs" C:\gone\out\b C:/gone/out/c"#).as_deref(), Some(r#""D:\\kept\\a.rs" D:\kept\b D:/kept/c"#));
    }
}
