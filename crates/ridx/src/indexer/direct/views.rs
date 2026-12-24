/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the fast path remembers of a unit between runs, under `target/ridx-direct`:
//! - its interface (`interface/<unit>.bin`, see [`super::unit_interface`]), for the text its metadata was compiled from:
//!   the sources' digest it belongs to, the fingerprint, and the position of each interface token per file;
//! - its view (`views/<unit>.json`) of the units it depends on: the sources of each its shard's references point into,
//!   when it was compiled last, and which metadata it has for its dependents, against the sidecar it describes;
//! - the units whose text the compiler could not read (`unread.txt`), which keep the index of the text before.
//!
//! A view of a sidecar rewritten since (by Cargo) is none.

use super::unit_interface::UnitInterface;
use super::units::has_errors;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

/// The metadata a unit has for those that depend on it: of its last compile without errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Metadata {
    /// When it was written, in the count of compiles: one run of the builder has one number.
    pub made: u64,
    /// The digest of the sources it was compiled from, or of a later text with the same interface.
    pub sources: u64,
    /// Whether it is in `target/ridx-direct/deps`, else where the builder puts it.
    pub here: bool,
    /// Whether it is of a text before those sources: the positions in it are of that text. Only a library beside the index,
    /// whose own positions are in no shard, is left so.
    pub is_behind: bool,
}

/// A unit's view of its dependencies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UnitView {
    /// The sources digest of each dependency's metadata, as the unit's shard references it.
    pub deps: HashMap<String, u64>,
    /// When it was compiled last, with errors or without, in the same count.
    pub built: u64,
    pub metadata: Option<Metadata>,
}

/// What the records say of a unit.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Recorded {
    /// `None` when none was recorded for the sidecar as it is now, and the shard it names: a shard whose references were
    /// moved by a run that stopped before recording the view is no longer the one the view describes (review of bbc2b3aa).
    pub view: Option<UnitView>,
    /// Whether its last compile stopped on errors.
    pub has_errors: bool,
    /// The variant whose index it keeps, when it could not be compiled for its own.
    pub kept_from: Option<String>,
}

/// Where the records of the fast path live, for a workspace.
#[derive(Debug, Clone)]
pub(crate) struct Records {
    dir: PathBuf,
}

impl Records {
    pub(crate) fn new(direct_dir: &Path) -> Self {
        Self { dir: direct_dir.to_path_buf() }
    }

    fn path(&self, kind: &str, unit: &str) -> PathBuf {
        self.dir.join(kind).join(format!("{unit}.json"))
    }

    fn interface_path(&self, unit: &str) -> PathBuf {
        self.dir.join("interface").join(format!("{unit}.bin"))
    }

    /// The interface recorded for `unit`, of whatever sources; with its `positions` or without.
    pub(crate) fn interface(&self, unit: &str, positions: bool) -> Option<UnitInterface> {
        UnitInterface::load(&self.interface_path(unit), positions)
    }

    pub(crate) fn store_interface(&self, unit: &str, interface: &UnitInterface) {
        write_atomically(&self.interface_path(unit), &interface.to_bytes());
    }

    /// What is recorded of `unit`, whose sidecar is at `sidecar`.
    pub(crate) fn read(&self, unit: &str, sidecar: &Path) -> Recorded {
        let Ok(bytes) = fs::read(sidecar) else { return Recorded::default() };
        let record: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let view = state_of(&bytes, &record).and_then(|state| self.view(unit, &state));
        Recorded { view, has_errors: has_errors(&record), kept_from: record["kept_from"].as_str().map(str::to_string) }
    }

    /// The view recorded for `unit` when its sidecar and its shard were in `state`.
    fn view(&self, unit: &str, state: &(String, String)) -> Option<UnitView> {
        let v: Value = serde_json::from_slice(&fs::read(self.path("views", unit)).ok()?).ok()?;
        if v["sidecar"] != state.0 || v["shard"] != state.1 {
            return None;
        }
        let deps = v["deps"].as_object()?.iter().map(|(d, s)| Some((d.clone(), hex(s)?))).collect::<Option<_>>()?;
        // A view without it was recorded by an older version.
        let metadata = match v.get("metadata")? {
            Value::Null => None,
            m => Some(Metadata { made: m["made"].as_u64()?, sources: hex(&m["sources"])?, here: m["here"].as_bool()?, is_behind: m["is_behind"].as_bool()? }),
        };
        Some(UnitView { deps, built: v["built"].as_u64()?, metadata })
    }

    pub(crate) fn store_view(&self, unit: &str, sidecar: &Path, view: &UnitView) {
        let state = fs::read(sidecar).ok().and_then(|bytes| state_of(&bytes, &serde_json::from_slice(&bytes).ok()?));
        let Some((sidecar, shard)) = state else { return };
        let deps: serde_json::Map<String, Value> = view.deps.iter().map(|(d, s)| (d.clone(), json!(format!("{s:016x}")))).collect();
        let metadata = view.metadata.map(|m| json!({ "made": m.made, "sources": format!("{:016x}", m.sources), "here": m.here, "is_behind": m.is_behind }));
        let v = json!({ "sidecar": sidecar, "shard": shard, "deps": deps, "built": view.built, "metadata": metadata });
        if let Ok(bytes) = serde_json::to_vec(&v) {
            write_atomically(&self.path("views", unit), &bytes);
        }
    }

    pub(crate) fn forget_view(&self, unit: &str) {
        let _ = fs::remove_file(self.path("views", unit));
    }

    /// The units whose text the compiler could not read in the last run.
    pub(crate) fn unread(&self) -> BTreeSet<String> {
        fs::read_to_string(self.dir.join("unread.txt")).unwrap_or_default().lines().map(str::to_string).collect()
    }

    pub(crate) fn store_unread(&self, units: &BTreeSet<String>) {
        let path = self.dir.join("unread.txt");
        if units.is_empty() {
            let _ = fs::remove_file(path);
        } else {
            write_atomically(&path, units.iter().map(|unit| format!("{unit}\n")).collect::<String>().as_bytes());
        }
    }
}

/// The digest of a sidecar's text `bytes`, and the size and modification time of the shard its `record` names: a shard is
/// replaced whole (written next to it, then renamed) whenever it changes, compiled or moved.
fn state_of(bytes: &[u8], record: &Value) -> Option<(String, String)> {
    let shard = match record["object_path"].as_str().map(fs::metadata) {
        None => "none".to_string(),
        Some(Ok(m)) => format!("{}:{}", m.len(), m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos()),
        Some(Err(_)) => return None,
    };
    Some((format!("{:016x}", ridx_format::fnv1a_64(bytes)), shard))
}

fn hex(v: &Value) -> Option<u64> {
    u64::from_str_radix(v.as_str()?, 16).ok()
}

fn write_atomically(path: &Path, bytes: &[u8]) {
    let Some(dir) = path.parent() else { return };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!(".{}.tmp.{}", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    if fs::write(&tmp, bytes).is_ok() && fs::rename(&tmp, path).is_ok() {
        return;
    }
    let _ = fs::remove_file(&tmp);
}

#[cfg(test)]
mod tests {
    use super::super::unit_interface::read_interface;
    use super::*;

    #[test]
    fn test_records_hold_only_for_the_state_they_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("lib.rs"), "pub fn f() {}\n").unwrap();
        fs::write(root.join("data.txt"), "x").unwrap();
        let own: HashMap<String, u64> =
            [("lib.rs", "pub fn f() {}\n"), ("data.txt", "x")].iter().map(|(f, t)| (f.to_string(), ridx_format::normalized_source_hash(t.as_bytes()))).collect();
        let interface = read_interface(root, &own).expect("the recorded text is on disk");
        assert_eq!(interface.files["lib.rs"].len(), 7, "the file, `pub fn f ( )` and the body: {:?}", interface.files);
        assert!(!interface.files.contains_key("data.txt"));

        let records = Records::new(&root.join("target/ridx-direct"));
        records.store_interface("a-1", &interface);
        assert_eq!(records.interface("a-1", true).as_ref(), Some(&interface));
        let head = records.interface("a-1", false).unwrap();
        assert_eq!((head.sources, head.fingerprint, head.files.len()), (interface.sources, interface.fingerprint, 0), "without the positions");

        let sidecar = root.join("a-1.json");
        fs::write(&sidecar, "{}").unwrap();
        let recorded = || records.read("a-1", &sidecar).view;
        let view = UnitView { deps: [("b-1".to_string(), 7)].into(), built: 3, metadata: None };
        records.store_view("a-1", &sidecar, &view);
        assert_eq!(recorded(), Some(view.clone()));
        let view = UnitView { metadata: Some(Metadata { made: 2, sources: u64::MAX, here: true, is_behind: true }), ..view };
        records.store_view("a-1", &sidecar, &view);
        assert_eq!(recorded(), Some(view.clone()));
        fs::write(&sidecar, "{\"rewritten\":1}").unwrap();
        assert!(recorded().is_none(), "a sidecar rewritten since (Cargo)");

        // Review of bbc2b3aa: a shard replaced after the view was recorded (references moved by a run that stopped
        // before recording its view) is not the shard the view describes.
        let shard = root.join("a-1.ridx");
        fs::write(&shard, "one").unwrap();
        fs::write(&sidecar, serde_json::to_vec(&json!({ "object_path": shard.display().to_string() })).unwrap()).unwrap();
        records.store_view("a-1", &sidecar, &view);
        assert!(recorded().is_some());
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(root.join("a-1.ridx.tmp"), "two").unwrap();
        fs::rename(root.join("a-1.ridx.tmp"), &shard).unwrap();
        assert!(recorded().is_none(), "the shard was replaced since");

        fs::write(root.join("lib.rs"), "pub fn f() { 1; }\n").unwrap();
        assert!(read_interface(root, &own).is_none(), "the file moved on from the recorded text");
    }

    #[test]
    fn test_what_a_sidecar_says_of_its_unit() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path());
        let sidecar = dir.path().join("a-1.json");
        let said = |record: Value| {
            fs::write(&sidecar, record.to_string()).unwrap();
            let Recorded { has_errors, kept_from, .. } = records.read("a-1", &sidecar);
            (has_errors, kept_from)
        };
        assert_eq!(said(json!({ "generation": "1700000000" })), (false, None));
        assert_eq!(said(json!({ "generation": "1700000000-errors" })), (true, None));
        assert_eq!(said(json!({ "generation": "1700000000", "kept_from": "dev-1" })), (false, Some("dev-1".into())));

        assert!(records.unread().is_empty());
        let units = BTreeSet::from(["a-1".to_string(), "b-1".to_string()]);
        records.store_unread(&units);
        assert_eq!(records.unread(), units);
        records.store_unread(&BTreeSet::new());
        assert!(records.unread().is_empty());
    }
}
