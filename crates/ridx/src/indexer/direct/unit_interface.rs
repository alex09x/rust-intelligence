/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A unit's interface (see [`super::interface`]): of its sources on disk, and in the form the fast path keeps it.

use super::interface::file_interface;
use super::text_marks::Fnv;
use super::units::{hash_matches, source_hashes, UNRECORDED};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// A unit's interface (see [`super::interface`]) for the sources whose digest is `sources`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnitInterface {
    pub sources: u64,
    pub fingerprint: u64,
    /// Where each file starts, and then its interface tokens, by the file's name as the sidecar records it; none for a file
    /// that is not Rust.
    pub files: BTreeMap<String, Vec<(u32, u32)>>,
}

/// The digest of a unit's own sources, as its sidecar records their hashes.
pub(crate) fn sources_digest(own_hashes: &HashMap<String, u64>) -> u64 {
    let mut files: Vec<(&String, &u64)> = own_hashes.iter().collect();
    files.sort();
    let mut h = Fnv::new();
    for (file, hash) in files {
        h.write(file.as_bytes());
        h.write(&[0]);
        h.write(&hash.to_le_bytes());
    }
    h.finish()
}

/// The interface of the sources the unit's sidecar records (`own_hashes`), read from disk; `None` when a file is no
/// longer that text, or a Rust file does not balance.
pub(crate) fn read_interface(work_dir: &Path, own_hashes: &HashMap<String, u64>) -> Option<UnitInterface> {
    // A source without a hash leaves no text to hold the interface to, and is not read (review of 28297b7b).
    if own_hashes.values().any(|&h| h == UNRECORDED) {
        return None;
    }
    let mut names: Vec<&String> = own_hashes.keys().collect();
    names.sort();
    let mut texts = Vec::with_capacity(names.len());
    for name in names {
        let bytes = fs::read(work_dir.join(name)).ok()?;
        if !hash_matches(source_hashes(&bytes), own_hashes[name]) {
            return None;
        }
        texts.push((name, work_dir.join(name).canonicalize().ok(), bytes));
    }
    let embedded = embedded_files(&texts);
    let mut fingerprint = Fnv::new();
    let mut files = BTreeMap::new();
    for (name, path, bytes) in &texts {
        fingerprint.write(name.as_bytes());
        fingerprint.write(&[0]);
        let is_data = embedded.as_ref().is_none_or(|e| path.as_ref().is_some_and(|p| e.contains(p)));
        if name.ends_with(".rs") {
            let file = file_interface(std::str::from_utf8(bytes).ok()?)?;
            // A Rust file the unit embeds (`include_str!`) is its data too, compared whole (review of 6b27649c).
            let hash = if is_data { ridx_format::fnv1a_64(bytes) } else { file.hash };
            fingerprint.write(&[u8::from(is_data)]);
            fingerprint.write(&hash.to_le_bytes());
            files.insert(name.to_string(), file.positions);
        } else {
            fingerprint.write(&ridx_format::fnv1a_64(bytes).to_le_bytes());
        }
    }
    Some(UnitInterface { sources: sources_digest(own_hashes), fingerprint: fingerprint.finish(), files })
}

const MAGIC: &[u8] = b"RIDXIF2\n";

impl UnitInterface {
    /// The one in the file at `path`; without its positions (`files` empty) unless `positions`, which only a moved
    /// dependency needs: a large crate's are megabytes.
    pub(super) fn load(path: &Path, positions: bool) -> Option<Self> {
        let bytes = if positions {
            fs::read(path).ok()?
        } else {
            let mut head = vec![0; MAGIC.len() + 16];
            std::io::Read::read_exact(&mut fs::File::open(path).ok()?, &mut head).ok()?;
            head
        };
        let mut r = Bytes(bytes.strip_prefix(MAGIC)?);
        let (sources, fingerprint) = (r.u64()?, r.u64()?);
        let mut files = BTreeMap::new();
        if !positions {
            return Some(Self { sources, fingerprint, files });
        }
        for _ in 0..r.u32()? {
            let len = r.u32()? as usize;
            let name = String::from_utf8(r.take(len)?.to_vec()).ok()?;
            let count = r.u32()? as usize;
            let positions = (0..count).map(|_| Some((r.u32()?, r.u32()?))).collect::<Option<Vec<_>>>()?;
            files.insert(name, positions);
        }
        Some(Self { sources, fingerprint, files })
    }

    /// The content of its file. Positions are many (one per interface token of the crate): little-endian words, not JSON.
    pub(super) fn to_bytes(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(self.sources.to_le_bytes());
        out.extend(self.fingerprint.to_le_bytes());
        out.extend((self.files.len() as u32).to_le_bytes());
        for (name, positions) in &self.files {
            out.extend((name.len() as u32).to_le_bytes());
            out.extend(name.as_bytes());
            out.extend((positions.len() as u32).to_le_bytes());
            for &(line, col) in positions {
                out.extend(line.to_le_bytes());
                out.extend(col.to_le_bytes());
            }
        }
        out
    }
}

/// A little-endian reader over a record.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = (self.0.get(..n)?, self.0.get(n..)?);
        self.0 = rest;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }

    fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }
}

/// The files the unit's Rust sources embed as text or bytes (`include_str!("..")`, `include_bytes!("..")`), by canonical
/// path; `None` when one names its file other than by a plain literal (`concat!(env!(..), ..)`): it may be any.
fn embedded_files(texts: &[(&String, Option<PathBuf>, Vec<u8>)]) -> Option<HashSet<PathBuf>> {
    use ridx_syntax::TokenKind;
    let mut out = HashSet::new();
    for (name, path, bytes) in texts {
        let Some(text) = name.ends_with(".rs").then(|| std::str::from_utf8(bytes).ok()).flatten() else { continue };
        let tokens: Vec<ridx_syntax::Token> = ridx_syntax::lex(text).into_iter().filter(|t| !t.is_trivia()).collect();
        let at = |i: usize| tokens.get(i).map(|t| (t.kind, &text[t.start as usize..t.end as usize]));
        for i in 0..tokens.len() {
            if !matches!(at(i), Some((TokenKind::Ident, "include_str" | "include_bytes"))) || at(i + 1).map(|t| t.0) != Some(TokenKind::Bang) {
                continue;
            }
            let literal = match (at(i + 2), at(i + 3), at(i + 4)) {
                (Some((TokenKind::LParen, _)), Some((TokenKind::Str, lit)), Some((TokenKind::RParen | TokenKind::Comma, _))) if !lit.contains('\\') => lit.trim_matches('"'),
                _ => return None,
            };
            let dir = path.as_ref().and_then(|p| p.parent())?;
            out.extend(dir.join(literal).canonicalize().ok());
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review of 28297b7b: an own source an older driver recorded no hash for gives no interface, and is not read.
    #[test]
    fn test_a_source_without_a_hash_gives_no_interface() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("lib.rs"), "pub fn a() {}\n").unwrap();
        let mut own = HashMap::from([("lib.rs".to_string(), ridx_format::normalized_source_hash(b"pub fn a() {}\n"))]);
        assert!(read_interface(root, &own).is_some());
        fs::write(root.join("shared.rs"), "pub fn s() {}\n").unwrap();
        own.insert(root.join("shared.rs").display().to_string(), UNRECORDED);
        assert!(read_interface(root, &own).is_none());
    }

    /// Review of 6b27649c: a Rust file the unit embeds as text is data, and a body edit of it changes the interface.
    #[test]
    fn test_a_rust_file_embedded_as_text_is_compared_whole() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let fingerprint = |lib: &str, data: &str| {
            fs::write(root.join("lib.rs"), lib).unwrap();
            fs::write(root.join("data.rs"), data).unwrap();
            let own: HashMap<String, u64> = [("lib.rs", lib), ("data.rs", data)].iter().map(|(f, t)| (f.to_string(), ridx_format::normalized_source_hash(t.as_bytes()))).collect();
            read_interface(root, &own).unwrap().fingerprint
        };
        let plain = "mod data;\n";
        assert_eq!(fingerprint(plain, "pub fn d() { 1; }\n"), fingerprint(plain, "pub fn d() { 2; }\n"), "a module's body");
        let embeds = "mod data;\npub const SRC: &str = include_str!(\"data.rs\");\n";
        assert_ne!(fingerprint(embeds, "pub fn d() { 1; }\n"), fingerprint(embeds, "pub fn d() { 2; }\n"), "the text embedded");
        let any = "mod data;\npub const SRC: &str = include_str!(concat!(env!(\"OUT_DIR\"), \"/x\"));\n";
        assert_ne!(fingerprint(any, "pub fn d() { 1; }\n"), fingerprint(any, "pub fn d() { 2; }\n"), "a path no literal names: any file");
    }
}
