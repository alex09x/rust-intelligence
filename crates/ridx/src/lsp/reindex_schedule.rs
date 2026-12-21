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
use std::time::{Duration, Instant};

pub(super) const MARKER: &str = "target/ridx/pending-sources";

#[derive(Default)]
pub(super) struct Batch {
    first: Option<Instant>,
    last: Option<Instant>,
    count: usize,
    files: Option<usize>,
}

impl Batch {
    fn defer(&mut self, root: &Path, distinct: bool) -> bool {
        let now = Instant::now();
        if self.first.is_none() {
            // A restart before the timer fires must catch up even if the
            // client never opens the affected files again.
            if let Err(e) = std::fs::File::create_new(root.join(MARKER)) {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    return false;
                }
            }
            self.first = Some(now);
        }
        self.last = Some(now);
        self.count += usize::from(distinct);
        true
    }

    fn due(&mut self, now: Instant, size: impl FnOnce() -> usize) -> bool {
        let Some(last) = self.last else { return false };
        if self.first.is_some_and(|t| now.duration_since(t) >= Duration::from_secs(300)) {
            return true;
        }
        let quiet = now.duration_since(last);
        if quiet < Duration::from_secs(2) {
            return false;
        }
        let files = *self.files.get_or_insert_with(size);
        self.count >= files.div_ceil(200).clamp(2, 128) || quiet >= Duration::from_secs(if files >= 10000 { 120 } else { 30 })
    }
}

// Count a source shared by a library and its tests once. No directory walk,
// Cargo metadata or file reads on the typing path.
fn workspace_size(mr: &crate::lsp::MultiRootWorkspace, root: &Path) -> usize {
    let Some(ws) = mr.find_workspace_for_path(root) else { return 0 };
    let mut files = std::collections::HashSet::new();
    for (i, reader) in ws.readers().iter().enumerate() {
        if ws.is_reader_external(i) {
            continue;
        }
        let base = ws.source_root_at(i).unwrap_or(root);
        for id in 0..reader.files_count() {
            let path = Path::new(reader.get_file(id));
            if path.extension().is_some_and(|e| e == "rs") {
                files.insert(ridx_format::join_resolving_overlap(base, path));
            }
        }
    }
    files.len()
}

impl RootState {
    fn begin(&mut self) -> Option<u64> {
        self.batch = Batch::default();
        if self.running_since.is_some() {
            self.again = true;
            return None;
        }
        self.run += 1;
        self.running_since = Some(SystemTime::now());
        Some(self.registration)
    }
}

impl Reindexer {
    /// Records a run asked for `root`, for a file changed to `change`'s content (`None`: a first index): the
    /// registration to start it under, or `None` when none starts (one runs, and another is queued after it, or this
    /// content is read already).
    pub(super) fn record(&self, root: &Path, change: Option<(PathBuf, Option<u64>)>) -> Option<u64> {
        self.record_mode(root, change, false)
    }

    pub(super) fn record_mode(&self, root: &Path, change: Option<(PathBuf, Option<u64>)>, defer: bool) -> Option<u64> {
        let published = change.as_ref().filter(|(file, _)| *file == root.join("Cargo.lock")).and_then(|_| events::published_lock(root));
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let st =
            roots.entry(root.to_path_buf()).or_insert_with(|| RootState { registration: REGISTRATIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed), ..RootState::default() });
        if let Some((file, content)) = change {
            if published.is_some() && st.running_since.is_none() && st.last_error.is_none() {
                if published == content {
                    st.seen.insert(file, content);
                    return None;
                }
            } else if st.seen.get(&file) == Some(&content) {
                return None;
            }
            // The next run reads it: the one queued after a run, or the one starting now.
            st.pending = st.run + 1;
            let distinct = st.changed.insert(file.clone(), st.pending) != Some(st.pending);
            st.seen.insert(file, content);
            if defer && !st.again && st.last_error.is_none() && st.batch.defer(root, distinct) {
                return None;
            }
        }
        st.begin()
    }

    pub(crate) fn flush_due(&self, mr: &crate::lsp::MultiRootWorkspace) {
        let now = Instant::now();
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        for (root, st) in roots.iter_mut() {
            if st.running_since.is_none() && st.batch.due(now, || workspace_size(mr, root)) {
                if let Some(exe) = ridx_exe() {
                    if let Some(id) = st.begin() {
                        self.spawn(root, exe, id);
                    }
                }
            }
        }
    }

    pub(crate) fn flush_file(&self, root: &Path, file: &Path) {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) = roots.get_mut(root).filter(|s| s.batch.first.is_some() && s.changed.get(file).is_some_and(|&n| n > s.run)) {
            if let Some(exe) = ridx_exe() {
                if let Some(id) = st.begin() {
                    self.spawn(root, exe, id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_saves_count_once_and_a_restart_recovers_the_batch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("target/ridx")).unwrap();
        std::fs::write(root.join(MANIFEST), "{}").unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        let re = Reindexer::new();
        for i in 0..10 {
            assert_eq!(re.record_mode(root, Some((root.join("lib.rs"), Some(i))), true), None);
        }
        assert!(needs_first_index(root));
        assert!(re.pending_of(root));
        assert!(!re.is_running(root));
        let mut states = re.roots.lock().unwrap();
        let st = states.get_mut(root).unwrap();
        assert_eq!(st.batch.count, 1);
        let last = st.batch.last.unwrap();
        assert!(!st.batch.due(last + Duration::from_secs(3), || 1000));
        assert!(st.batch.due(last + Duration::from_secs(30), || unreachable!()));
        drop(states);
        for i in 0..4 {
            re.record_mode(root, Some((root.join(format!("{i}.rs")), Some(1))), true);
        }
        let mut states = re.roots.lock().unwrap();
        let st = states.get_mut(root).unwrap();
        let last = st.batch.last.unwrap();
        assert!(!st.batch.due(last, || unreachable!()));
        assert!(st.batch.due(last + Duration::from_secs(2), || unreachable!()));
        let id = st.begin().unwrap();
        drop(states);
        re.record_mode(root, Some((root.join("lib.rs"), Some(12))), true);
        assert!(!Reindexer::end_run(&re.roots, &re.finished, &re.ended, root, id, None, None));
        re.take_finished();
        assert!(root.join(MARKER).exists());
        assert_eq!(re.staleness_of(root).0, vec![root.join("lib.rs")]);
        let id = re.record(root, Some((root.join("Cargo.toml"), Some(1)))).unwrap();
        assert!(!Reindexer::end_run(&re.roots, &re.finished, &re.ended, root, id, None, None));
        assert!(!needs_first_index(root));
    }
}
