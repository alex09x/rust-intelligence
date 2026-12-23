/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Tests of `reindex_start`.

use super::*;

fn indexed(root: &Path) {
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"w\"\n").unwrap();
    std::fs::create_dir_all(root.join("target/ridx")).unwrap();
    std::fs::write(root.join(MANIFEST), "{}").unwrap();
}

/// A Cargo workspace gets a run when it opens, not a folder without `Cargo.toml`, nor a library's sources in a cache.
#[test]
fn test_a_cargo_workspace_is_indexed_when_it_opens() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(!keeps_index(root), "no Cargo.toml");
    let registry = root.join(".cargo/registry/src/index.crates.io-1/serde-1.0.0");
    std::fs::create_dir_all(&registry).unwrap();
    std::fs::write(registry.join("Cargo.toml"), "[package]\nname = \"serde\"\n").unwrap();
    assert!(!keeps_index(&registry), "a dependency's sources");
    indexed(root);
    assert!(keeps_index(root), "with an index too");

    let r = Reindexer::new();
    r.index_at_start(root);
    r.check_loaded(&[root.to_path_buf()]);
    assert!(r.roots().is_empty(), "the test binary runs no indexing");
    r.queue_first_index(root);
    assert_eq!(r.start_queued(), [root.to_path_buf()]);
    assert!(r.queued_roots().is_empty(), "the folders of `initialize` are taken at `initialized`");
}

/// ocr review of PR #94: with an index chosen elsewhere, the check of a folder loaded the folder's own in its place.
#[test]
fn test_an_index_chosen_elsewhere_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let root = &ridx_format::canonicalize_best_effort(dir.path());
    let checked = |index_path: Option<PathBuf>| {
        let r = Reindexer::new();
        r.answers_from(index_path.as_deref(), Some(root));
        r.record_start(root).is_some()
    };
    assert!(checked(None) && !checked(Some("/elsewhere".into())), "without one of its own too");
    indexed(root);
    assert!(checked(None) && checked(Some(root.to_path_buf())) && checked(Some(root.join("target/ridx"))), "its own");
    for other in ["/elsewhere".into(), "/copy/target/ridx".into(), root.join("target/ridx/variants/dev-1"), root.join("w.ridx")] {
        assert!(!checked(Some(other.clone())), "{other:?}");
    }
    let r = Reindexer::new();
    r.answers_from(Some(Path::new("/elsewhere")), Some(Path::new("/another/workspace")));
    assert!(r.record_start(root).is_some(), "the index chosen is of another workspace");
}

/// Issue #93: the index on disk was taken as current. Changes are pending until its check ends, and a check that finds
/// nothing changed loads nothing.
#[test]
fn test_an_index_on_disk_is_pending_until_it_is_checked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let end = |r: &Reindexer, id, error: Option<&str>, unchanged| Reindexer::end_run(&r.roots, &r.finished, &r.ended, root, id, error.map(str::to_string), None, unchanged);

    let first = Reindexer::new();
    first.record_start(root).unwrap();
    assert!(!first.pending_of(root), "a first index: no index to be stale");
    assert!(Reindexer::manifest_to_check(&first.roots, root).is_none());

    indexed(root);
    for (error, unchanged, pending, loaded) in [(None, true, false, 0), (None, false, false, 1), (Some("no driver"), false, true, 0)] {
        let r = Reindexer::new();
        let id = r.record_start(root).expect("a check starts");
        assert!(r.pending_of(root) && r.is_running(root));
        assert!(r.record_start(root).is_none(), "once per session");
        assert_eq!(Reindexer::manifest_to_check(&r.roots, root).as_deref(), Some(&b"{}"[..]));
        assert!(!end(&r, id, error, unchanged));
        assert_eq!(r.take_finished().len(), loaded, "{error:?} {unchanged}");
        assert_eq!(r.pending_of(root), pending, "{error:?} {unchanged}");
        assert_eq!(r.progress_snapshot().1, [root.to_path_buf()], "the check of the diagnostics waits for its end");
        assert!(r.record_start(root).is_none(), "nor again after it");
        assert!(Reindexer::manifest_to_check(&r.roots, root).is_none(), "a run after it is no check");
    }

    // A file of the shared cache is gone. The run of another server may make it, and this check finds nothing to do.
    let lacking = |names: &str| {
        let manifest = format!(
            "{{\"version\": \"2.0\", \"format_version\": 5, \"generation\": 1, \"active_variant_id\": \"dev\", \"variant_dir\": \"variants/dev\", \"profile\": \"dev\"{names}}}"
        );
        std::fs::write(root.join(MANIFEST), manifest).unwrap();
        let r = Reindexer::new();
        r.record_start(root).unwrap();
        Reindexer::manifest_to_check(&r.roots, root).is_none()
    };
    assert!(!lacking(""));
    assert!(lacking(", \"sysroot_cas_key\": \"no-such-key\""));
    assert!(lacking(", \"dependency_shards\": [{\"name\": \"dep\", \"version\": \"1.0.0\", \"unit_key\": \"no-such-unit\", \"object_path\": \"/none.ridx\"}]"));

    // A file saved while the check runs is read by the run after it, which loads its index as any other.
    let r = Reindexer::new();
    let id = r.record_start(root).unwrap();
    assert!(r.record(root, Some((root.join("src/lib.rs"), Some(1)))).is_none());
    assert!(end(&r, id, None, true), "one more run");
    assert!(r.pending_of(root) && r.take_finished().is_empty());
    assert!(!end(&r, id, None, false));
    assert_eq!(r.take_finished().len(), 1);
    assert!(!r.pending_of(root));
}
