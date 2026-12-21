/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The source text each workspace file had when it was indexed, kept by its hash under `target/ridx/sources`.
//!
//! The server maps a buffer onto the index through the text the index was compiled from: a line of the live buffer
//! to the compiled line. It knows that text when the buffer or the file on disk still hashes as the index records;
//! a file changed on disk before the server opened it (a checkout, a pull, a save made while no server ran) hashes
//! otherwise, and with no compiled text to map through, the whole file lost the index until the next reindex. The
//! snapshot is that text.

use ridx_format::{fnv1a_64, normalized_source_hash};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Where the snapshots of an index directory live.
fn snapshot_dir(base_out_dir: &Path) -> PathBuf {
    base_out_dir.join("sources")
}

fn snapshot_name(hash: u64) -> String {
    format!("{hash:016x}.rs")
}

/// The workspace files and recorded hashes of the active sidecars of `variant_out_dir` (those whose shard exists), in
/// sidecar name order, and whether every sidecar could be read. A variant without `.deps` has none, all read; one
/// whose `.deps` or an entry of it cannot be listed is not read whole.
fn recorded_hashes(variant_out_dir: &Path) -> (Vec<(String, Option<u64>)>, bool) {
    let (mut sidecars, mut complete) = (Vec::new(), true);
    match fs::read_dir(variant_out_dir.join(".deps")) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(e) if super::replace_file::is_sidecar(&e.path()) => sidecars.push(e.path()),
                    Ok(_) => {}
                    Err(_) => complete = false,
                }
            }
        }
        Err(e) => complete = e.kind() == std::io::ErrorKind::NotFound,
    }
    sidecars.sort();
    let mut out = Vec::new();
    for sidecar in sidecars {
        let Some(side) = fs::read(&sidecar).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else {
            complete = false;
            continue;
        };
        let active = side["object_path"].as_str().is_none_or(|o| Path::new(o).is_file());
        if side["is_dependency"].as_bool() != Some(false) || !active {
            continue;
        }
        let Some(hashes) = side["file_hashes"].as_object() else { continue };
        out.extend(hashes.iter().map(|(file, h)| (file.clone(), h.as_u64())));
    }
    (out, complete)
}

/// The file of a variant directory listing the snapshots its active sidecars name, one per line. Pruning reads these
/// lists instead of every sidecar of every variant, which took seconds of each save in a workspace with tens of
/// variants and tens of thousands of sidecars.
fn names_file(variant_out_dir: &Path) -> PathBuf {
    variant_out_dir.join("source_snapshots.txt")
}

/// The first line of a list: when the variant's `.deps` last changed before the list was taken from it. Every change
/// there renames a file into it or out of it, which moves that time, so a list holds only while the line matches: a
/// run stopped after it replaced sidecars, before it published, leaves a list that no longer does.
fn deps_stamp(variant_out_dir: &Path) -> String {
    let modified = fs::metadata(variant_out_dir.join(".deps")).and_then(|m| m.modified()).ok();
    match modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
        Some(d) => format!("deps {}.{:09}", d.as_secs(), d.subsec_nanos()),
        None => "deps -".to_string(),
    }
}

fn names_of(recorded: &[(String, Option<u64>)]) -> Vec<String> {
    let mut names: Vec<String> = recorded.iter().filter_map(|(_, h)| *h).map(snapshot_name).collect();
    names.sort();
    names.dedup();
    names
}

/// Writes the list of `names` under `stamp`, whole or not at all. A list that cannot be written goes away, and pruning
/// reads the sidecars again; so does the list of a scan that could not read every sidecar (`complete` false): a
/// sidecar that becomes readable again leaves `.deps` as it was, and a list without its names would hold (review of
/// PR #27).
fn write_names(variant_out_dir: &Path, stamp: &str, names: &[String], complete: bool) {
    let (tmp, file) = (variant_out_dir.join(format!(".source_snapshots.txt.tmp.{}", std::process::id())), names_file(variant_out_dir));
    if !complete {
        let _ = fs::remove_file(&file);
        return;
    }
    let text: String = std::iter::once(stamp).chain(names.iter().map(String::as_str)).map(|line| format!("{line}\n")).collect();
    if fs::write(&tmp, text).is_err() || fs::rename(&tmp, &file).is_err() {
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(&file);
    }
}

/// The snapshots `variant_out_dir` names: its list while `.deps` is as the list was taken, else its sidecars, whose
/// names become its list. A list taken while a run changed the sidecars carries the time from before the change, so
/// it does not hold either.
fn named_snapshots(variant_out_dir: &Path) -> Vec<String> {
    let stamp = deps_stamp(variant_out_dir);
    if let Ok(text) = fs::read_to_string(names_file(variant_out_dir)) {
        let mut lines = text.lines();
        if lines.next() == Some(stamp.as_str()) {
            return lines.map(str::to_string).collect();
        }
    }
    let (recorded, complete) = recorded_hashes(variant_out_dir);
    let names = names_of(&recorded);
    write_names(variant_out_dir, &stamp, &names, complete);
    names
}

/// Records the text of every workspace source file that is on disk as the variant compiled it. Runs before the
/// variant's manifest is published, so a server reading that manifest finds the snapshots it names.
pub(crate) fn write_source_snapshots(base_out_dir: &Path, variant_out_dir: &Path, work_dir: &Path) {
    let stamp = deps_stamp(variant_out_dir);
    let (recorded, complete) = recorded_hashes(variant_out_dir);
    // The list goes first: another run pruning in between would delete a snapshot the old list does not name.
    write_names(variant_out_dir, &stamp, &names_of(&recorded), complete);
    let dir = snapshot_dir(base_out_dir);
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut seen_files = HashSet::new();
    // The driver records absolute names canonical, which on Windows is not how `work_dir` is written (`\\?\C:\w`).
    let canonical_root = ridx_format::canonicalize_best_effort(work_dir);
    for (file, recorded) in recorded {
        let path = Path::new(&file);
        // A file is done once one sidecar's hash matched it: an older sidecar left in `.deps` for the same file
        // records a hash from before the edit.
        if !path.is_absolute() || !(path.starts_with(work_dir) || path.starts_with(&canonical_root)) || seen_files.contains(&file) {
            continue;
        }
        let Ok(bytes) = fs::read(path) else { continue };
        let norm = normalized_source_hash(&bytes);
        if recorded != Some(fnv1a_64(&bytes)) && recorded != Some(norm) {
            continue; // changed since it was compiled: the index holds an older text
        }
        let name = snapshot_name(norm);
        let target = dir.join(&name);
        if !target.is_file() {
            let tmp = dir.join(format!("{name}.tmp.{}", std::process::id()));
            if fs::write(&tmp, &bytes).is_err() || fs::rename(&tmp, &target).is_err() {
                let _ = fs::remove_file(&tmp);
                continue;
            }
        }
        seen_files.insert(file);
    }
}

/// Removes the snapshots no variant names any more. A text an active sidecar of any variant records stays, though the
/// file moved on: a crate that failed to rebuild keeps its last good shards, whose text this is, and another variant
/// (`--release`, other features) keeps its own. Runs after the manifest is published.
pub(crate) fn prune_source_snapshots(base_out_dir: &Path) {
    let dir = snapshot_dir(base_out_dir);
    let mut kept = HashSet::new();
    for variant in fs::read_dir(base_out_dir.join("variants")).into_iter().flatten().flatten() {
        kept.extend(named_snapshots(&variant.path()));
    }
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // A `.tmp.<pid>` file is another indexer's snapshot being written.
        if !kept.contains(&name) && !name.contains(".tmp.") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// The text `file` had when it was compiled into the index that records its hash as `hash`, from the snapshots of
/// the nearest index directory above it.
pub fn compiled_source_snapshot(file: &str, hash: u64) -> Option<String> {
    let name = snapshot_name(hash);
    Path::new(file).ancestors().skip(1).map(|d| snapshot_dir(&d.join("target/ridx")).join(&name)).find(|p| p.is_file()).and_then(|p| fs::read_to_string(p).ok())
}

/// The lines of a file not open here, from the text it was compiled from (recorded as `hash`) to the text on disk:
/// `None` while the two are the same or no snapshot knows the compiled one. A file changed on disk since its crate last
/// built keeps the index of the text before, whose lines moved.
pub fn disk_line_map(file: &str, hash: u64) -> Option<crate::overlay::LineMap> {
    let disk = fs::read_to_string(file).ok()?;
    if normalized_source_hash(disk.as_bytes()) == hash || fnv1a_64(disk.as_bytes()) == hash {
        return None;
    }
    compiled_source_snapshot(file, hash).map(|compiled| crate::overlay::LineMap::new(&compiled, &disk))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What publishing a variant does to the snapshots.
    fn publish(base: &Path, variant: &Path, work_dir: &Path) {
        write_source_snapshots(base, variant, work_dir);
        prune_source_snapshots(base);
    }

    #[test]
    fn test_snapshots_of_another_variant_and_of_dropped_shards() {
        let root = std::env::temp_dir().join(format!("ridx_snapshots_variants_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let base = root.join("target/ridx");
        let (dev, rel) = (base.join("variants/dev-x"), base.join("variants/release-y"));
        fs::create_dir_all(dev.join(".deps")).unwrap();
        fs::create_dir_all(rel.join(".deps")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        let lib = root.join("src/lib.rs");
        fs::write(&lib, "pub fn r() {}\n").unwrap();
        let (r, d) = (normalized_source_hash(b"pub fn r() {}\n"), normalized_source_hash(b"pub fn d() {}\n"));
        let shard = rel.join("app.ridx");
        fs::write(&shard, b"x").unwrap();
        let side = |h: u64, obj: &Path| serde_json::json!({ "is_dependency": false, "object_path": obj.display().to_string(), "file_hashes": { lib.display().to_string(): h } });
        fs::write(rel.join(".deps/app.json"), side(r, &shard).to_string()).unwrap();
        publish(&base, &rel, &root);
        // The dev variant, indexed later from another text, must not delete the release variant's snapshot.
        fs::write(&lib, "pub fn d() {}\n").unwrap();
        let dev_shard = dev.join("app.ridx");
        fs::write(&dev_shard, b"x").unwrap();
        fs::write(dev.join(".deps/app.json"), side(d, &dev_shard).to_string()).unwrap();
        // A sidecar whose shard is gone names nothing.
        fs::write(dev.join(".deps/gone.json"), side(7, &dev.join("gone.ridx")).to_string()).unwrap();
        fs::write(snapshot_dir(&base).join(snapshot_name(7)), "old").unwrap();
        publish(&base, &dev, &root);
        let path = lib.display().to_string();
        assert_eq!(compiled_source_snapshot(&path, r).as_deref(), Some("pub fn r() {}\n"), "the release variant's text stays");
        assert_eq!(compiled_source_snapshot(&path, d).as_deref(), Some("pub fn d() {}\n"));
        assert!(compiled_source_snapshot(&path, 7).is_none(), "an inactive sidecar keeps no snapshot");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_snapshots_keep_the_compiled_text_of_workspace_files_only() {
        let root = std::env::temp_dir().join(format!("ridx_snapshots_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (base, variant) = (root.join("target/ridx"), root.join("target/ridx/variants/dev-x"));
        fs::create_dir_all(variant.join(".deps")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        let (lib, edited) = (root.join("src/lib.rs"), root.join("src/edited.rs"));
        fs::write(&lib, "pub fn a() {}\n").unwrap();
        fs::write(&edited, "pub fn b() {}\n").unwrap();
        let compiled_b = normalized_source_hash(b"pub fn b() {}\n");
        let side = serde_json::json!({ "is_dependency": false, "file_hashes": {
            lib.display().to_string(): fnv1a_64(b"pub fn a() {}\n"), "src/lib.rs": fnv1a_64(b"pub fn a() {}\n"),
            edited.display().to_string(): compiled_b,
        }});
        fs::write(variant.join(".deps/app.json"), side.to_string()).unwrap();
        fs::write(variant.join(".deps/dep.json"), serde_json::json!({ "is_dependency": true, "file_hashes": { "/elsewhere/x.rs": 1 } }).to_string()).unwrap();
        // An older sidecar of the same crate, read first, records `edited.rs` as it was before.
        let older = serde_json::json!({ "is_dependency": false, "file_hashes": { edited.display().to_string(): 42 } });
        fs::write(variant.join(".deps/aaa_app_older.json"), older.to_string()).unwrap();
        fs::create_dir_all(snapshot_dir(&base)).unwrap();
        fs::write(snapshot_dir(&base).join("0000000000000001.rs"), "old").unwrap();
        publish(&base, &variant, &root);

        // The file is edited on disk after the index was built: the snapshot still gives the text it was compiled from.
        fs::write(&edited, "pub fn b() {}\n// edited on disk\n").unwrap();
        assert_eq!(compiled_source_snapshot(&edited.display().to_string(), compiled_b).as_deref(), Some("pub fn b() {}\n"));
        let a = normalized_source_hash(b"pub fn a() {}\n");
        assert_eq!(compiled_source_snapshot(&lib.display().to_string(), a).as_deref(), Some("pub fn a() {}\n"));
        assert!(compiled_source_snapshot(&lib.display().to_string(), 7).is_none(), "no snapshot of another text");
        let mut names: Vec<String> = fs::read_dir(snapshot_dir(&base)).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        let mut expected = vec![snapshot_name(a), snapshot_name(compiled_b)];
        expected.sort();
        assert_eq!(names, expected, "one snapshot per compiled text, none left over");

        // A run in which the crate does not build keeps its last good sidecar, which still names the old text: the
        // snapshot of that text stays, the file on disk having moved on.
        publish(&base, &variant, &root);
        assert_eq!(compiled_source_snapshot(&edited.display().to_string(), compiled_b).as_deref(), Some("pub fn b() {}\n"));

        // The next run, from the edited file, drops the snapshot of the text no index names any more.
        let side = serde_json::json!({ "is_dependency": false, "file_hashes": { edited.display().to_string(): fnv1a_64(b"pub fn b() {}\n// edited on disk\n") } });
        fs::write(variant.join(".deps/app.json"), side.to_string()).unwrap();
        publish(&base, &variant, &root);
        assert!(compiled_source_snapshot(&edited.display().to_string(), compiled_b).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /// Pruning reads the list of names each variant keeps, not its sidecars, while the variant's `.deps` is as the
    /// list was taken. A variant published before the lists were kept gets one from its sidecars the first time, and
    /// so does one whose sidecars a run replaced without publishing (review of PR #27).
    #[test]
    fn test_pruning_reads_the_list_of_names_each_variant_keeps() {
        let root = std::env::temp_dir().join(format!("ridx_snapshots_lists_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let base = root.join("target/ridx");
        let (old, new) = (base.join("variants/dev-old"), base.join("variants/dev-new"));
        fs::create_dir_all(old.join(".deps")).unwrap();
        fs::create_dir_all(new.join(".deps")).unwrap();
        fs::create_dir_all(snapshot_dir(&base)).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        let lib = root.join("src/lib.rs");
        let path = lib.display().to_string();
        let (o, n) = (normalized_source_hash(b"pub fn o() {}\n"), normalized_source_hash(b"pub fn n() {}\n"));
        let side = |h: u64, obj: &Path| serde_json::json!({ "is_dependency": false, "object_path": obj.display().to_string(), "file_hashes": { path.clone(): h } });
        // The old variant, as an earlier ridx left it: a sidecar and its snapshot, no list.
        fs::write(old.join("app.ridx"), b"x").unwrap();
        fs::write(old.join(".deps/app.json"), side(o, &old.join("app.ridx")).to_string()).unwrap();
        fs::write(snapshot_dir(&base).join(snapshot_name(o)), "pub fn o() {}\n").unwrap();

        fs::write(&lib, "pub fn n() {}\n").unwrap();
        fs::write(new.join("app.ridx"), b"x").unwrap();
        fs::write(new.join(".deps/app.json"), side(n, &new.join("app.ridx")).to_string()).unwrap();
        publish(&base, &new, &root);
        let listed = |v: &Path| fs::read_to_string(names_file(v)).unwrap().lines().skip(1).map(str::to_string).collect::<Vec<_>>();
        assert_eq!(listed(&new), [snapshot_name(n)]);
        assert_eq!(listed(&old), [snapshot_name(o)], "made from its sidecars");
        assert_eq!(compiled_source_snapshot(&path, o).as_deref(), Some("pub fn o() {}\n"));

        // From now on its sidecars are not read: one made unreadable in place, which leaves `.deps` as it was, changes
        // nothing.
        fs::write(old.join(".deps/app.json"), "not json").unwrap();
        prune_source_snapshots(&base);
        assert_eq!(compiled_source_snapshot(&path, o).as_deref(), Some("pub fn o() {}\n"));
        assert_eq!(compiled_source_snapshot(&path, n).as_deref(), Some("pub fn n() {}\n"));

        // A run replaces the old variant's sidecar, as the driver does, and stops before publishing: its list no
        // longer holds, and the text its sidecar names now stays.
        let b = normalized_source_hash(b"pub fn b() {}\n");
        fs::write(snapshot_dir(&base).join(snapshot_name(b)), "pub fn b() {}\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        fs::write(old.join(".deps/.tmp_app.json"), side(b, &old.join("app.ridx")).to_string()).unwrap();
        fs::rename(old.join(".deps/.tmp_app.json"), old.join(".deps/app.json")).unwrap();
        prune_source_snapshots(&base);
        assert_eq!(compiled_source_snapshot(&path, b).as_deref(), Some("pub fn b() {}\n"));
        assert!(compiled_source_snapshot(&path, o).is_none(), "no variant names the text from before");
        assert_eq!(listed(&old), [snapshot_name(b)]);
        let left: Vec<String> = fs::read_dir(&old).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(left.iter().all(|n| !n.contains(".tmp.")), "no temporary list left behind: {left:?}");
        let _ = fs::remove_dir_all(&root);
    }

    /// A scan that could not read every sidecar leaves no list: the sidecar, readable again, changes nothing in `.deps`,
    /// and a list without its names would still hold (review of PR #27).
    #[test]
    fn test_a_sidecar_that_cannot_be_read_leaves_no_list() {
        let root = std::env::temp_dir().join(format!("ridx_snapshots_unreadable_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let base = root.join("target/ridx");
        let v = base.join("variants/dev-v");
        fs::create_dir_all(v.join(".deps")).unwrap();
        fs::create_dir_all(snapshot_dir(&base)).unwrap();
        let path = root.join("src/lib.rs").display().to_string();
        let (a, b) = (normalized_source_hash(b"pub fn a() {}\n"), normalized_source_hash(b"pub fn b() {}\n"));
        fs::write(v.join("app.ridx"), b"x").unwrap();
        let side = |h: u64| serde_json::json!({ "is_dependency": false, "object_path": v.join("app.ridx").display().to_string(), "file_hashes": { path.clone(): h } }).to_string();
        fs::write(v.join(".deps/a.json"), side(a)).unwrap();
        fs::write(v.join(".deps/b.json"), "{ cut short").unwrap();
        fs::write(snapshot_dir(&base).join(snapshot_name(a)), "pub fn a() {}\n").unwrap();
        prune_source_snapshots(&base);
        assert!(!names_file(&v).exists(), "no list from a scan that missed a sidecar");
        assert!(compiled_source_snapshot(&path, a).is_some());

        // Readable again, written in place: the next scan reads it, and its text is kept from then on.
        fs::write(v.join(".deps/b.json"), side(b)).unwrap();
        fs::write(snapshot_dir(&base).join(snapshot_name(b)), "pub fn b() {}\n").unwrap();
        prune_source_snapshots(&base);
        let mut both = vec![snapshot_name(a), snapshot_name(b)];
        both.sort();
        assert_eq!(fs::read_to_string(names_file(&v)).unwrap().lines().skip(1).collect::<Vec<_>>(), both);
        assert_eq!(compiled_source_snapshot(&path, b).as_deref(), Some("pub fn b() {}\n"));

        // A `.deps` that cannot be listed (here a file) is not read whole either; a variant without one names nothing,
        // and that is its whole list (third review).
        let (unlisted, empty) = (base.join("variants/dev-unlisted"), base.join("variants/dev-empty"));
        fs::create_dir_all(&unlisted).unwrap();
        fs::write(unlisted.join(".deps"), "").unwrap();
        fs::create_dir_all(&empty).unwrap();
        prune_source_snapshots(&base);
        assert!(!names_file(&unlisted).exists(), "no list from a `.deps` that could not be listed");
        assert_eq!(fs::read_to_string(names_file(&empty)).unwrap(), "deps -\n");
        let _ = fs::remove_dir_all(&root);
    }

    /// A file not open here, changed on disk since its crate built: a line the index records moves to where it is now,
    /// a line changed since maps to none, and an unchanged file needs no map.
    #[test]
    fn test_the_lines_of_a_file_changed_on_disk_since_it_was_indexed() {
        let root = std::env::temp_dir().join(format!("ridx_snapshots_moved_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let base = root.join("target/ridx");
        fs::create_dir_all(snapshot_dir(&base)).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        let compiled = "pub fn keep() {}\n\npub fn is_loaded() -> bool {\n    true\n}\n";
        let hash = normalized_source_hash(compiled.as_bytes());
        fs::write(snapshot_dir(&base).join(snapshot_name(hash)), compiled).unwrap();
        let file = root.join("src/outcome.rs");
        let path = file.display().to_string();
        fs::write(&file, compiled).unwrap();
        assert!(disk_line_map(&path, hash).is_none(), "unchanged: the index's lines stand");
        fs::write(&file, format!("// a note\n// another\n{}", compiled.replace("pub fn keep() {}", "pub fn keep(x: u8) {}"))).unwrap();
        let map = disk_line_map(&path, hash).expect("the snapshot maps it");
        assert_eq!(map.to_live(3), Some(5), "`is_loaded`, two lines down");
        assert_eq!(map.to_live(1), None, "the line changed since");
        assert!(disk_line_map(&path, 7).is_none(), "no snapshot of that text: nothing to map through");
        let _ = fs::remove_dir_all(&root);
    }
}
