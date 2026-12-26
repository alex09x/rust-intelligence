/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use crate::indexer::orchestrate::lock_index_dir;
use crate::indexer::tests::{lock_indexer_test, new_test_dir, EnvGuard};

fn days_ago(days: u64) -> SystemTime {
    SystemTime::now() - Duration::from_secs(days * DAY + 60)
}

/// Writes `path`, last written `written` days ago and read `read` days ago.
fn file(path: &Path, written: u64, read: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "text").unwrap();
    let times = fs::FileTimes::new().set_modified(days_ago(written)).set_accessed(days_ago(read));
    fs::OpenOptions::new().write(true).open(path).unwrap().set_times(times).unwrap();
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = files(dir).map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// The pass of `dir` noted for today was yesterday, the first one `first` days ago.
fn a_day_later(dir: &Path, first: u64) {
    file(&dir.join(LOOKED_THROUGH), 1, 1);
    let first = days_ago(first).duration_since(UNIX_EPOCH).unwrap().as_secs().to_string();
    let noted = fs::OpenOptions::new().write(true).truncate(true).open(dir.join(LOOKED_THROUGH)).unwrap();
    std::io::Write::write_all(&mut &noted, first.as_bytes()).unwrap();
    noted.set_modified(days_ago(1)).unwrap();
}

#[test]
fn test_an_index_and_a_build_not_used_for_a_week_go() {
    let _test = lock_indexer_test();
    let dir = new_test_dir("ridx_unused_indexes");
    let (base, cache) = (dir.0.join("target/ridx"), dir.0.join("cache"));
    let (variants, builds) = (base.join("variants"), dir.0.join("target/ridx_cargo"));
    fs::create_dir_all(&cache).unwrap();
    for (name, used) in [("dev-0000000000000001", 30), ("dev-0000000000000002", 8), ("nobuild-dev-0000000000000003", 8), ("release-0000000000000004", 6), ("dev-kept-by-me", 30)] {
        file(&variants.join(name).join(USED), used, used);
        file(&variants.join(name).join("a.ridx"), 30, 30);
    }
    // Written by an older version.
    file(&variants.join("dev-0000000000000005/a.ridx"), 30, 30);
    file(&variants.join("dev-0000000000000006"), 30, 30);
    file(&builds.join("dev-00000000000000aa/debug/deps/liba.rmeta"), 30, 30);
    file(&builds.join("dev-00000000000000aa").join(USED), 7, 7);
    file(&builds.join("dev-00000000000000bb").join(USED), 0, 0);
    fs::write(base.join("ridx_manifest.json"), "{\"variant_dir\": \"variants/dev-0000000000000001\", \"complete\": true}").unwrap();

    let deleted = clean(&base, &cache);
    // Three files in the two indexes and the build directory each have a note.
    assert_eq!(deleted, Deleted { indexes: 2, builds: 1, cached: 0, bytes: 6 * 4 });
    assert_eq!(deleted.told().unwrap(), "deleted 2 indexes not used for 7 days, 1 build directory not used for 7 days (0.0 MB)");
    let left = ["dev-0000000000000001", "dev-0000000000000005", "dev-0000000000000006", "dev-kept-by-me", "release-0000000000000004"];
    assert_eq!(names(&variants), left);
    assert_eq!(names(&builds), ["dev-00000000000000bb"]);
    assert!(!base.join(ASIDE).exists());

    // The one of the older version counts as used until now, and one pass a day is enough.
    let old = variants.join("dev-0000000000000005");
    file(&old.join(USED), 8, 8);
    assert_eq!(clean(&base, &cache), Deleted::default());
    // Not while a run goes.
    a_day_later(&base, 1);
    let run = lock_index_dir(&base).unwrap();
    assert_eq!(clean(&base, &cache), Deleted::default());
    drop(run);
    let off = EnvGuard::set("RIDX_CLEAN", "0");
    assert_eq!(clean(&base, &cache), Deleted::default());
    drop(off);
    assert!(old.is_dir());
    assert_eq!(clean(&base, &cache).indexes, 1);
    assert!(!old.exists());
    assert_eq!(Deleted::default().told(), None);

    // The build directories beside an index that is elsewhere may be of another workspace.
    let elsewhere = dir.0.join("other/index");
    let build = dir.0.join("other/ridx_cargo/dev-00000000000000cc");
    file(&build.join(USED), 30, 30);
    file(&elsewhere.join("variants/dev-0000000000000001").join(USED), 30, 30);
    fs::write(elsewhere.join("ridx_manifest.json"), "{\"variant_dir\": \"variants/dev-0000000000000002\", \"complete\": true}").unwrap();
    assert_eq!(clean(&elsewhere, &cache), Deleted { indexes: 1, bytes: 4, ..Deleted::default() });
    assert!(build.is_dir());
}

#[test]
fn test_a_cached_file_not_used_for_a_month_goes() {
    let _test = lock_indexer_test();
    let dir = new_test_dir("ridx_unused_cache");
    let (base, cache) = (dir.0.join("target/ridx"), dir.0.join("ridx/v5"));
    let objects = cache.join("objects");
    let unused = ["ab/ab00000000000001.ridx", "ab/ab00000000000002.tmp.77"];
    let of_others = ["ab/ab00000000000003.ridx", "ab/notes.txt", "mine/mine.ridx", "readme"];
    unused.iter().for_each(|name| file(&objects.join(name), 40, 31));
    file(&objects.join(of_others[0]), 40, 29);
    of_others[1..].iter().for_each(|name| file(&objects.join(name), 40, 40));
    // What a build script wrote goes with the index that names it, or after one that was not finished.
    let (written, of_used) = (["ab/ab00000000000001.out/sub/made.rs", "ab/ab00000000000004.out/made.rs"], ["ab/ab00000000000003.out/made.rs", "ab/ab00000000000005.out/made.rs"]);
    written.iter().chain(&of_used[..1]).for_each(|name| file(&objects.join(name), 40, 40));
    file(&objects.join(of_used[1]), 2, 2);
    // One that is being written: an old file was there, or nothing yet.
    file(&objects.join("ab/ab00000000000005.out/before.rs"), 40, 40);
    fs::create_dir_all(objects.join("ab/ab00000000000006.out")).unwrap();
    // The index of a library is one in its parts.
    let (gone, kept) = (cache.join("sysroot/00000000000000aa"), cache.join("sysroot/00000000000000bb"));
    for (library, last) in [(&gone, 40), (&kept, 2)] {
        ["core.ridx", "alloc.ridx"].iter().for_each(|part| file(&library.join(part), 40, 40));
        file(&library.join("std.ridx"), 40, last);
    }
    file(&dir.0.join("ridx/v3/driver_hash.cache"), 40, 40);
    file(&dir.0.join("ridx/v4/objects/cd/cd00000000000001.ridx"), 40, 40);
    for left in ["ridx/v6/objects/ab/ab00000000000001.ridx", "ridx/v/a", "ridx/notes/a", "v4/v4.ridx"] {
        file(&dir.0.join(left), 40, 40);
    }
    // A link leads to what is not of the cache.
    #[cfg(unix)]
    for link in ["ridx/v2", "ridx/v5/objects/v4", "ridx/v5/sysroot/00000000000000cc"] {
        std::os::unix::fs::symlink(dir.0.join("v4"), dir.0.join(link)).unwrap();
    }

    // What a workspace took before this version is not known.
    assert_eq!(clean(&base, &cache), Deleted::default());
    a_day_later(&cache, 29);
    assert_eq!(clean(&base, &cache), Deleted::default());
    a_day_later(&cache, 30);
    let deleted = clean(&base, &cache);
    assert_eq!(deleted, Deleted { cached: 2 + 2 + 3 + 2, bytes: 9 * 4, ..Deleted::default() });
    assert_eq!(deleted.told().unwrap(), "deleted 9 files of the shared cache not used for 30 days (0.0 MB)");
    assert!(["ab/ab00000000000001.out", "ab/ab00000000000004.out"].iter().all(|dir| !objects.join(dir).exists()) && of_used.iter().all(|name| objects.join(name).is_file()));
    assert!(["ab/ab00000000000005.out/before.rs", "ab/ab00000000000006.out"].iter().all(|name| objects.join(name).exists()));
    assert!(unused.iter().all(|name| !objects.join(name).exists()) && of_others.iter().all(|name| objects.join(name).is_file()));
    assert!(!gone.exists() && names(&kept) == ["alloc.ridx", "core.ridx", "std.ridx"]);
    assert_eq!(names(&dir.0.join("ridx")), if cfg!(unix) { vec!["notes", "v", "v2", "v5", "v6"] } else { vec!["notes", "v", "v5", "v6"] });
    assert_eq!(names(&dir.0.join("v4")), ["v4.ridx"]);
}
