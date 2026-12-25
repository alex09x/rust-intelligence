/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Corpus source loader (`CorpusSourceDb`), UTF-8 `(line, char_col)` <-> byte offset converter
//! (`LineIndex`), and `.deps/*.json` compilation-unit metadata loader for `v5` parity runs.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ridx_format::{join_resolving_overlap, WorkspaceIndex};
use ridx_syntax::name_res::{join_norm_into, join_norm_path, Edition, FileId, SourceDb};

/// Fast `(1-based line, 1-based char_col)` <-> UTF-8 byte offset converter for one source file.
#[derive(Clone)]
pub struct LineIndex {
    line_starts: Arc<Vec<u32>>,
    is_ascii: bool,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let is_ascii = bytes.is_ascii();
        let mut line_starts = Vec::with_capacity(bytes.len() / 28 + 2);
        line_starts.push(0);
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                line_starts.push((i + 1) as u32);
            }
        }
        Self { line_starts: Arc::new(line_starts), is_ascii }
    }

    #[inline]
    pub fn is_ascii(&self) -> bool {
        self.is_ascii
    }

    #[inline]
    pub fn line_str<'a>(&self, text: &'a str, line_1: u32) -> Option<(usize, &'a str)> {
        let li = line_1.checked_sub(1)? as usize;
        let start = *self.line_starts.get(li)? as usize;
        let end = self.line_starts.get(li + 1).map_or(text.len(), |&e| (e as usize).saturating_sub(1));
        let s = text.get(start..end)?;
        Some((start, s.strip_suffix('\r').unwrap_or(s)))
    }

    /// Converts 1-based `(line, char_col)` (matching `rustc` `SourceMap::lookup_char_pos`) to UTF-8 byte offset.
    #[inline]
    pub fn to_byte(&self, text: &str, line_1: u32, col_1: u32) -> Option<u32> {
        let li = line_1.checked_sub(1)? as usize;
        let line_start = *self.line_starts.get(li)? as usize;
        let char_off = col_1.checked_sub(1)? as usize;
        if self.is_ascii {
            let off = line_start.checked_add(char_off)?;
            return (off <= text.len()).then_some(off as u32);
        }
        let slice = text.get(line_start..)?;
        if char_off == 0 {
            return Some(line_start as u32);
        }
        let mut seen = 0usize;
        for (byte_idx, _) in slice.char_indices() {
            if seen == char_off {
                return Some((line_start + byte_idx) as u32);
            }
            seen += 1;
        }
        (seen == char_off).then_some((line_start + slice.len()) as u32)
    }

    /// Converts UTF-8 byte offset to 1-based `(line, char_col)`.
    pub fn to_line_col(&self, text: &str, byte_off: u32) -> (u32, u32) {
        let b = (byte_off as usize).min(text.len());
        let li = self.line_starts.partition_point(|&s| (s as usize) <= b).saturating_sub(1);
        let ls = self.line_starts[li] as usize;
        let col = if self.is_ascii { b - ls + 1 } else { text[ls..b].chars().count() + 1 };
        ((li + 1) as u32, col as u32)
    }
}

pub struct CorpusFile {
    pub rel_path: String,
    /// The text that the index was made from. Of a file that the index does not have, and where that text is not known, the one on
    /// disk when the file was read first.
    pub text: Arc<String>,
    pub lines: LineIndex,
    /// The text on disk, where that is another one.
    pub(super) newer: Option<Box<super::disk_text::Newer>>,
    pub(super) stamp: Option<super::disk_text::Stamp>,
}

/// Workspace-wide `SourceDb` holding all `.rs` files under a corpus checkout.
pub struct CorpusSourceDb {
    pub ws_root: PathBuf,
    pub canon_root: PathBuf,
    pub files: Vec<CorpusFile>,
    pub(crate) by_rel: HashMap<String, FileId>,
    pub(crate) by_abs: HashMap<PathBuf, FileId>,
}

impl CorpusSourceDb {
    pub fn lookup_abs_or_rel(&self, source_root: Option<&Path>, raw_file: &str) -> Option<FileId> {
        let p = Path::new(raw_file);
        if p.is_absolute() {
            if let Some(&fid) = self.by_abs.get(p) {
                return Some(fid);
            }
            if let Ok(rel) = p.strip_prefix(&self.ws_root).or_else(|_| p.strip_prefix(&self.canon_root)) {
                let norm = join_norm_path("", &rel.to_string_lossy());
                if let Some(&fid) = self.by_rel.get(&norm) {
                    return Some(fid);
                }
            }
            return None;
        }
        if let Some(sr) = source_root {
            let joined = sr.join(p);
            if let Some(&fid) = self.by_abs.get(&joined) {
                return Some(fid);
            }
            if let Ok(rel) = joined.strip_prefix(&self.ws_root).or_else(|_| joined.strip_prefix(&self.canon_root)) {
                let norm = join_norm_path("", &rel.to_string_lossy());
                if let Some(&fid) = self.by_rel.get(&norm) {
                    return Some(fid);
                }
            }
        }
        let norm = join_norm_path("", raw_file);
        self.by_rel.get(&norm).copied()
    }
}

impl SourceDb for CorpusSourceDb {
    #[inline]
    fn resolve_path(&self, normalized_path: &str) -> Option<FileId> {
        if let Some(&fid) = self.by_rel.get(normalized_path) {
            return Some(fid);
        }
        if normalized_path.starts_with('/') {
            return self.lookup_abs_or_rel(None, normalized_path);
        }
        None
    }

    #[inline]
    fn file_path(&self, file: FileId) -> &str {
        self.files.get(file.0 as usize).map_or("", |f| f.rel_path.as_str())
    }

    #[inline]
    fn file_text(&self, file: FileId) -> &str {
        self.files.get(file.0 as usize).map_or("", |f| f.text.as_str())
    }
}

pub(crate) fn collect_rs_files(dir: &Path, ancestors: &mut Vec<PathBuf>, out: &mut Vec<PathBuf>) {
    if dir == Path::new("/") || ancestors.len() >= 32 {
        return;
    }
    let Ok(canon_dir) = dir.canonicalize() else {
        return;
    };
    if ancestors.contains(&canon_dir) {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    ancestors.push(canon_dir);
    for entry in rd.flatten() {
        let p = entry.path();
        let Ok(md) = fs::metadata(&p) else {
            continue;
        };
        if md.is_dir() {
            let name = entry.file_name();
            if matches!(name.to_str(), Some("target" | ".git" | "node_modules")) {
                continue;
            }
            collect_rs_files(&p, ancestors, out);
        } else if md.is_file() && p.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(p);
        }
    }
    ancestors.pop();
}

/// Extracted sidecar metadata for one `IndexReader` slot in `WorkspaceIndex`.
pub struct ReaderMeta {
    pub crate_name: String,
    pub edition: Edition,
    pub is_dependency: bool,
    /// Whether code of the workspace only uses it: a dependency, or a crate of the standard library.
    pub is_library: bool,
    /// Whether it is a crate of the standard library.
    pub is_sysroot: bool,
    pub target_kind: String,
    pub is_test_harness: bool,
    /// Whether the index has the crate, and not the crate compiled with its tests (`WorkspaceIndex::not_indexed`).
    pub lacks_tests: bool,
    pub source_root: Option<PathBuf>,
    pub root_rs_abs: Option<PathBuf>,
    pub extern_units: BTreeMap<String, String>,
    /// The crates of the toolchain that Cargo hands to it by their names alone: `proc_macro`.
    pub named_crates: Vec<String>,
    pub env: BTreeMap<String, String>,
}

pub fn load_reader_metas(ws: &WorkspaceIndex) -> Vec<ReaderMeta> {
    let has_core = ws.readers().iter().any(|r| r.crate_name() == "core");
    (0..ws.crate_count()).map(|idx| load_reader_meta_at(ws, idx, has_core, true)).collect()
}

/// Adds the crates `named` to `units`. One can be there by its name and by the name with its unit, `args-440ff4197e92166f`.
fn add_units(units: &mut BTreeMap<String, String>, named: Vec<(&str, &str)>) {
    units.extend(named.iter().filter(|(name, _)| !name.contains('-')).map(|(name, unit)| (name.to_string(), unit.to_string())));
    for (name, unit) in named {
        units.entry(name.split('-').next().unwrap_or(name).to_string()).or_insert_with(|| unit.to_string());
    }
}

pub(crate) fn load_reader_meta_at(ws: &WorkspaceIndex, idx: usize, has_core_sysroot: bool, parse_sidecar: bool) -> ReaderMeta {
    let reader = &ws.readers()[idx];
    let mut crate_name = reader.crate_name().replace('-', "_");
    let mut edition = Edition::Edition2021;
    let mut is_dependency = ws.is_reader_dependency(idx);
    let is_library = has_core_sysroot && ws.meta_path_at(idx).is_none();
    let tk_opt = ws.target_kind_at(idx);
    let mut target_kind = tk_opt.map_or_else(String::new, |tk| tk.as_str().to_string());
    let mut is_test_harness = tk_opt == Some(ridx_format::TargetKind::Test);
    let mut source_root = ws.source_root_at(idx).map(Path::to_path_buf);
    // The sources of the standard library are in the toolchain, and its shards do not say where.
    let is_sysroot = is_library && source_root.is_none();
    let mut root_rs_abs: Option<PathBuf> = None;
    if let Some(folder) = is_sysroot.then(|| super::libraries::folder_in_toolchain(&crate_name)).flatten() {
        root_rs_abs = Some(folder.join("src/lib.rs"));
        source_root = Some(folder);
        edition = Edition::Edition2024;
    }
    let mut extern_units: BTreeMap<String, String> = BTreeMap::new();
    if ws.meta_path_at(idx).is_none() {
        add_units(&mut extern_units, ws.extern_units_at(idx).into_iter().flatten().map(|(name, unit)| (name.as_str(), unit.as_str())).collect());
    }
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    let mut named_crates = Vec::new();

    if parse_sidecar {
        if let Some(raw) = ws.meta_path_at(idx).and_then(|mp| fs::read_to_string(mp).ok()) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(n) = val.get("name").and_then(|v| v.as_str()) {
                    crate_name = n.replace('-', "_");
                }
                if let Some(dep) = val.get("is_dependency").and_then(|v| v.as_bool()) {
                    is_dependency = dep;
                }
                if let Some(tk) = val.get("target_kind").and_then(|v| v.as_str()) {
                    target_kind = tk.to_string();
                }
                if let Some(sr) = val.get("source_root").and_then(|v| v.as_str()) {
                    source_root = Some(PathBuf::from(sr));
                }
                if let Some(obj) = val.get("extern_units").and_then(|v| v.as_object()) {
                    add_units(&mut extern_units, obj.iter().filter_map(|(name, unit)| Some((name.as_str(), unit.as_str()?))).collect());
                }
                if let Some(obj) = val.get("env").and_then(|v| v.as_object()) {
                    for (k, v) in obj {
                        if let Some(ev) = v.as_str() {
                            env.insert(k.clone(), ev.to_string());
                        }
                    }
                }
                if let Some(args) = val.get("compiler_args").and_then(|v| v.as_array()) {
                    let args = parse_compiler_args(args.iter().filter_map(|x| x.as_str()), source_root.as_deref());
                    edition = args.edition.unwrap_or(edition);
                    is_test_harness |= args.is_test;
                    root_rs_abs = args.root;
                    named_crates = args.named_crates;
                    // The record has "lib" for this too.
                    if args.makes_macros {
                        target_kind = "proc-macro".to_string();
                    }
                }
            }
        }
    }
    let is_it = |of: &ridx_format::NotIndexed| {
        let is_target = of.target.replace('-', "_") == crate_name && (of.kind == "bin") == (target_kind == "bin");
        of.tests && is_target && env.get("CARGO_PKG_NAME") == Some(&of.package)
    };
    let lacks_tests = !is_dependency && !is_test_harness && ws.not_indexed().unwrap_or_default().iter().any(is_it);
    ReaderMeta { crate_name, edition, is_dependency, is_library, is_sysroot, target_kind, is_test_harness, lacks_tests, source_root, root_rs_abs, extern_units, named_crates, env }
}

#[inline]
pub fn resolve_include_in_corpus<'w>(src: &'w CorpusSourceDb, from_file: FileId, rel_or_abs: &str) -> Option<(FileId, &'w str)> {
    let base_dir = if from_file.is_some() {
        let fp = src.file_path(from_file);
        match fp.rfind('/') {
            Some(0) => "/",
            Some(idx) => &fp[..idx],
            None => "",
        }
    } else {
        ""
    };
    let mut norm = String::with_capacity(base_dir.len() + rel_or_abs.len() + 1);
    join_norm_into(&mut norm, base_dir, rel_or_abs, "");
    let fid = src.resolve_path(&norm)?;
    Some((fid, src.file_text(fid)))
}

pub fn include_bytes_len_in_corpus(src: &CorpusSourceDb, from_file: FileId, rel_or_abs: &str) -> Option<u64> {
    if let Some((_, text)) = resolve_include_in_corpus(src, from_file, rel_or_abs) {
        return Some(text.len() as u64);
    }
    let base_dir = if from_file.is_some() {
        let fp = src.file_path(from_file);
        match fp.rfind('/') {
            Some(0) => "/",
            Some(idx) => &fp[..idx],
            None => "",
        }
    } else {
        ""
    };
    let mut norm = String::with_capacity(base_dir.len() + rel_or_abs.len() + 1);
    join_norm_into(&mut norm, base_dir, rel_or_abs, "");
    let fs_path = if norm.starts_with('/') { PathBuf::from(&norm) } else { src.ws_root.join(&norm) };
    fs::metadata(&fs_path).ok().map(|m| m.len())
}

/// What the command line of a compilation tells about the crate.
#[derive(Debug, Default)]
struct CompilerArgs {
    edition: Option<Edition>,
    is_test: bool,
    root: Option<PathBuf>,
    makes_macros: bool,
    named_crates: Vec<String>,
}

/// Reads the command line `args`, the compiler first.
fn parse_compiler_args<'a>(args: impl Iterator<Item = &'a str>, source_root: Option<&Path>) -> CompilerArgs {
    let (mut args, mut found) = (args.skip(1), CompilerArgs::default());
    // A crate with a file is `name=path`.
    let named = |krate: &str| (!krate.contains('=')).then(|| krate.to_string());
    while let Some(arg) = args.next() {
        match arg {
            "--test" => found.is_test = true,
            "--edition" => found.edition = args.next().map(parse_edition),
            "--crate-type" => found.makes_macros |= args.next() == Some("proc-macro"),
            "--extern" => found.named_crates.extend(args.next().and_then(named)),
            _ if arg.starts_with("--extern=") => found.named_crates.extend(arg.strip_prefix("--extern=").and_then(named)),
            _ if arg.starts_with("--edition=") => found.edition = arg.strip_prefix("--edition=").map(parse_edition),
            _ if !arg.starts_with('-') && arg.ends_with(".rs") && found.root.is_none() => {
                // Cargo runs the compiler in the workspace: the path has the folder of the package, `app/src/lib.rs`.
                let path = Path::new(arg);
                found.root = Some(source_root.map_or_else(|| path.to_path_buf(), |folder| join_resolving_overlap(folder, path)));
            }
            _ => {}
        }
    }
    found
}

fn parse_edition(s: &str) -> Edition {
    match s {
        "2015" => Edition::Edition2015,
        "2018" => Edition::Edition2018,
        "2024" => Edition::Edition2024,
        _ => Edition::Edition2021,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_names_the_crates_without_a_file() {
        let args = ["rustc", "--extern", "serde=/deps/libserde.rmeta", "--extern", "proc_macro", "--extern=test", "--extern=log=/deps/liblog.rmeta", "app/src/lib.rs"];
        let found = parse_compiler_args(args.into_iter(), None);
        assert_eq!((found.named_crates, found.root), (vec!["proc_macro".to_string(), "test".into()], Some("app/src/lib.rs".into())));
    }
}
