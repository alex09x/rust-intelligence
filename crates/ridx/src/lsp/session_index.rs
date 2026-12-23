/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Answers on code typed since the last save. The index is built from the files on disk, so references, rename and
//! navigation missed what a buffer added (prod-code: two calls typed into a buffer, references 2 where
//! rust-analyzer has 4). On explicit demand after `QUIET` (or every pause in eager mode), the crates holding them are compiled
//! again from the buffers' text into an index of this session (`indexer::session`), which then answers in place of the
//! published one until a newer published index loads, or the buffers are all back to their files. The server loop's
//! side is `session_loop`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// How long the buffers of a workspace stay unchanged before their crates are compiled again.
const QUIET: Duration = Duration::from_millis(250);

/// An edited buffer as compiled: its key in the overlay manager, its path, its text.
#[derive(Clone)]
pub struct Snapshot {
    pub key: String,
    pub path: PathBuf,
    pub text: String,
    /// The opening of the document it was taken from (`DocumentOverlay::instance`).
    pub instance: u64,
}

/// What the published index of a root was when a session started: its manifest's change time and length.
pub(crate) fn published_stamp(root: &Path) -> Option<(SystemTime, u64)> {
    std::fs::metadata(root.join("target/ridx/ridx_manifest.json")).ok().and_then(|m| Some((m.modified().ok()?, m.len())))
}

struct RootState {
    /// This registration of the root, never reused: a build of a root forgotten and noted again is not this one's
    /// (review of 68375e6e: its epoch started from 0 again and an old build was taken).
    id: u64,
    /// The last edit not yet compiled.
    changed_at: Option<Instant>,
    building: bool,
    failure: Option<String>,
    /// The last build found libraries of the index gone (`session::LIBRARIES_GONE`), and no run was asked for yet.
    lost: bool,
    /// A run was asked for to build them again; no session was built since.
    restoring: bool,
    /// Counts the changes of base: a session built before one is dropped.
    epoch: u64,
    /// The session directory answering, and the published index it was built on.
    current: Option<(PathBuf, Option<(SystemTime, u64)>)>,
    /// Whether the directories left by servers that ended were removed.
    swept: bool,
    discard: bool,
}

impl Default for RootState {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self { id, changed_at: None, building: false, failure: None, lost: false, restoring: false, epoch: 0, current: None, swept: false, discard: false }
    }
}

/// A session index built, for the server to load, with the exact texts it compiled.
pub struct SessionBuilt {
    pub root: PathBuf,
    pub dir: PathBuf,
    pub buffers: Vec<Snapshot>,
    pub stamp: Option<(SystemTime, u64)>,
    /// What the compiler reported on the texts compiled.
    pub report: crate::indexer::session_report::CompilerReport,
    /// The index of `dir`, opened by the build: opening a workspace of 1,090 crates takes 0.85 s, and on the server loop
    /// every request typed meanwhile waited for it.
    pub index: Option<ridx_format::WorkspaceIndex>,
    epoch: u64,
    id: u64,
}

#[derive(Default)]
pub struct SessionIndexer {
    roots: Arc<Mutex<HashMap<PathBuf, RootState>>>,
    built: Arc<Mutex<Vec<SessionBuilt>>>,
    count: Arc<Mutex<u64>>,
    /// The roots with an index at the last `roots_removed`.
    known: Mutex<Vec<PathBuf>>,
    /// Per root, the open buffers as saved (canonical) its sessions compile too: a request waits for the compiler's
    /// diagnostics of their text (`want`).
    wanted: Mutex<HashMap<PathBuf, HashSet<PathBuf>>>,
}

impl SessionIndexer {
    /// Include the requested buffer even if it matches disk. A session of `root` is due when the buffer was not
    /// wanted yet, or when none is to run or running: a build that failed is tried again for a request asking again
    /// (review of 7501440b).
    pub fn want(&self, file: &Path, root: &Path) {
        let new = self.wanted.lock().unwrap_or_else(|e| e.into_inner()).entry(root.to_path_buf()).or_default().insert(file.to_path_buf());
        let idle = self.roots.lock().unwrap_or_else(|e| e.into_inner()).get(root).is_none_or(|st| !st.building && st.changed_at.is_none());
        if new || idle {
            self.note_change(root);
        }
    }

    /// Whether the sessions of `root` compile the buffer `file` (canonical) though it is as saved (`want`).
    pub fn is_wanted(&self, root: &Path, file: &Path) -> bool {
        self.wanted.lock().unwrap_or_else(|e| e.into_inner()).get(root).is_some_and(|w| w.contains(file))
    }

    /// In demand mode an edit invalidates an earlier request's snapshots. A request
    /// still waiting for a version renews its demand on the next loop turn.
    pub(super) fn edited(&self, root: &Path) {
        if std::env::var("RIDX_SESSION_INDEX").as_deref() == Ok("1") {
            self.note_change(root);
            return;
        }
        self.invalidate(root);
    }

    fn invalidate(&self, root: &Path) {
        self.wanted.lock().unwrap_or_else(|e| e.into_inner()).remove(root);
        if let Some(st) = self.roots.lock().unwrap_or_else(|e| e.into_inner()).get_mut(root) {
            st.epoch += 1;
            st.failure = None;
            st.changed_at = None;
            st.discard = st.current.is_some();
        }
    }

    /// Request a compiler snapshot after the quiet period.
    pub fn note_change(&self, root: &Path) {
        if session_off() {
            return;
        }
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).entry(root.to_path_buf()).or_default().changed_at = Some(Instant::now());
    }

    /// The session indexes built since the last call on the current base; one built before a change of base is dropped.
    pub fn take_built(&self) -> Vec<SessionBuilt> {
        let built = std::mem::take(&mut *self.built.lock().unwrap_or_else(|e| e.into_inner()));
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let (current, stale): (Vec<_>, Vec<_>) = built.into_iter().partition(|b| roots.get(&b.root).is_some_and(|st| st.id == b.id && st.epoch == b.epoch));
        for b in stale {
            let _ = std::fs::remove_dir_all(&b.dir);
        }
        current
    }

    /// `dir`, built on the published index `stamp`, now answers for `root`: the session directory it replaces goes.
    pub fn loaded(&self, root: &Path, dir: &Path, stamp: Option<(SystemTime, u64)>) {
        let previous = self.roots.lock().unwrap_or_else(|e| e.into_inner()).entry(root.to_path_buf()).or_default().current.replace((dir.to_path_buf(), stamp));
        if let Some((previous, _)) = previous.filter(|(p, _)| p != dir) {
            let _ = std::fs::remove_dir_all(previous);
        }
    }

    /// The published index of `root` changed (a reindex of this server's, `ridx index` by hand, a variant switch):
    /// builds in flight are dropped. Eager builds and outstanding requests follow the new base.
    /// Returns whether a session index answered,
    /// which the published index now replaces.
    pub fn published_loaded(&self, root: &Path) -> bool {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = roots.get_mut(root) else { return false };
        st.epoch += 1;
        if std::env::var("RIDX_SESSION_INDEX").as_deref() != Ok("1") {
            self.wanted.lock().unwrap_or_else(|e| e.into_inner()).remove(root);
        } else {
            st.changed_at = Some(Instant::now());
        }
        let Some((dir, _)) = st.current.take() else { return false };
        let _ = std::fs::remove_dir_all(dir);
        true
    }

    /// Ends the session index of `root` (no edited buffer left): whether one answered.
    pub fn retire(&self, root: &Path) -> bool {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let Some((dir, _)) = roots.get_mut(root).and_then(|st| st.current.take()) else { return false };
        let _ = std::fs::remove_dir_all(dir);
        true
    }

    /// The roots of `live` (the roots with an index now) were the last call's too; returns those of the last call `live`
    /// no longer has: removed.
    pub fn roots_removed(&self, live: &[PathBuf]) -> Vec<PathBuf> {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        let removed = known.iter().filter(|k| !live.contains(k)).cloned().collect();
        *known = live.to_vec();
        removed
    }

    /// Forgets every root `keep` does not keep (a workspace folder removed), a build of it in flight or done included:
    /// its directory goes, and a build of it is dropped when it ends (reviews of 2e1fcfb1 and 46ce96f2). Returns those
    /// roots.
    pub fn forget_unless(&self, keep: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let gone: Vec<PathBuf> = roots.keys().filter(|r| !keep(r)).cloned().collect();
        for root in &gone {
            if let Some((dir, _)) = roots.remove(root).and_then(|st| st.current) {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
        // Its buffers are wanted again if it is added back: a held pull then has a session of it scheduled (review of
        // 124dc616: the old mark kept it from scheduling one).
        self.wanted.lock().unwrap_or_else(|e| e.into_inner()).retain(|r, _| keep(r));
        gone
    }

    /// The roots whose session index answers while their published index has changed since it was built, by anyone
    /// (review of ca0c1ec7: the session's copy of the manifest hid a `ridx index` run by hand).
    pub fn published_changed(&self) -> Vec<PathBuf> {
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.iter().filter(|(root, st)| st.current.as_ref().is_some_and(|(_, stamp)| *stamp != published_stamp(root))).map(|(r, _)| r.clone()).collect()
    }

    /// For `ridx/status`: whether a session index of `root` is being built or waits to be, and whether one answers.
    pub fn state_of(&self, root: &Path) -> (bool, bool) {
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.get(root).map_or((false, false), |st| (st.building || st.changed_at.is_some(), st.current.is_some()))
    }

    /// Removes this server's session directories.
    pub fn shutdown(&self) {
        for st in self.roots.lock().unwrap_or_else(|e| e.into_inner()).values_mut() {
            if let Some((dir, _)) = st.current.take() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
}

#[path = "session_build.rs"]
mod build;

/// `RIDX_SESSION_INDEX=0` turns session indexes off.
fn session_off() -> bool {
    std::env::var("RIDX_SESSION_INDEX").is_ok_and(|v| v == "0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demand_does_not_make_later_edits_eager() {
        let s = SessionIndexer::default();
        let root = Path::new("/w");
        let file = Path::new("/w/a.rs");
        s.want(file, root);
        s.invalidate(root);
        assert!(!s.is_wanted(root, file));
        assert!(!s.activity(root).0);
        s.want(file, root);
        assert!(s.activity(root).0);
    }

    /// Review of ca0c1ec7: a change of base while no session answered yet lost the edit; with none left, the session
    /// index goes; one published by anyone else is noticed.
    #[test]
    fn test_sessions_follow_the_base_and_the_buffers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let s = SessionIndexer::default();
        s.note_change(&root);
        assert!(!s.published_loaded(&root) && s.state_of(&root).0, "no session answered, the edit is still due");

        let session = root.join("target/ridx/sessions/1-1");
        std::fs::create_dir_all(&session).unwrap();
        s.loaded(&root, &session, published_stamp(&root));
        assert!(s.published_changed().is_empty(), "same published index");
        std::fs::create_dir_all(root.join("target/ridx")).unwrap();
        std::fs::write(root.join("target/ridx/ridx_manifest.json"), "{}").unwrap();
        assert_eq!(s.published_changed(), vec![root.clone()], "a manifest published by anyone");

        s.loaded(&root, &session, published_stamp(&root));
        s.note_change(&root);
        std::thread::sleep(QUIET + Duration::from_millis(30));
        assert_eq!(s.start_due(|_| Vec::new()), vec![root.clone()], "nothing edited any more: back to the published index");
        assert!(s.retire(&root) && !session.exists());
        s.note_change(&root);
        std::thread::sleep(QUIET + Duration::from_millis(30));
        assert!(s.start_due(|_| Vec::new()).is_empty(), "no session to retire");
    }

    /// Review of 7501440b: a request asking again after a build of the wanted buffer failed scheduled nothing.
    #[test]
    fn test_a_wanted_buffer_is_tried_again_when_nothing_is_due() {
        let dir = tempfile::tempdir().unwrap();
        let (root, file) = (dir.path().join("w"), dir.path().join("w/a.rs"));
        let s = SessionIndexer::default();
        s.want(&file, &root);
        let due = |s: &SessionIndexer| s.roots.lock().unwrap()[&root].changed_at.is_some();
        assert!(due(&s));
        s.roots.lock().unwrap().get_mut(&root).unwrap().changed_at = None; // the build ran and failed
        s.want(&file, &root);
        assert!(due(&s), "asked again with nothing due: tried again");
        {
            let mut roots = s.roots.lock().unwrap();
            let st = roots.get_mut(&root).unwrap();
            st.changed_at = None;
            st.building = true;
        }
        s.want(&file, &root);
        assert!(!due(&s), "a build running: it is the one");
        // Review of 124dc616: a root removed and added back kept its mark, and a held pull scheduled nothing there.
        s.forget_unless(|r| r != root);
        assert!(!s.is_wanted(&root, &file), "forgotten with its root");
    }

    /// Review of 2e1fcfb1: a workspace folder removed kept its session.
    #[test]
    fn test_a_removed_root_takes_its_session_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let (root, other) = (dir.path().join("w"), dir.path().join("v"));
        let session = root.join("target/ridx/sessions/1-1");
        std::fs::create_dir_all(&session).unwrap();
        let s = SessionIndexer::default();
        s.loaded(&root, &session, None);
        s.note_change(&other);
        assert!(s.roots_removed(std::slice::from_ref(&root)).is_empty(), "first look");
        assert!(s.roots_removed(std::slice::from_ref(&root)).is_empty(), "nothing gone");
        let removed = s.roots_removed(&[]);
        assert_eq!(removed, vec![root.clone()], "a root with an index no more; one never indexed is not removed");
        assert_eq!(s.forget_unless(|r| !removed.iter().any(|g| g == r)), vec![root.clone()]);
        assert!(!session.exists() && s.state_of(&root) == (false, false) && s.state_of(&other).0);
    }

    /// Review of 46ce96f2: a root removed while its first session built (none answering yet) kept that build.
    #[test]
    fn test_a_root_removed_during_its_first_build_drops_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("w");
        let s = SessionIndexer::default();
        s.note_change(&root);
        let old = s.roots.lock().unwrap()[&root].id;
        s.forget_unless(|_| false);
        s.note_change(&root);
        s.built.lock().unwrap().push(SessionBuilt {
            root: root.clone(),
            dir: dir.path().join("gone"),
            buffers: Vec::new(),
            stamp: None,
            report: Default::default(),
            index: None,
            epoch: 0,
            id: old,
        });
        assert!(s.take_built().is_empty());
    }

    /// Review of 68375e6e: a build of a root forgotten and noted again (its epoch back at 0) was taken.
    #[test]
    fn test_a_build_of_an_earlier_registration_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("w");
        let s = SessionIndexer::default();
        s.loaded(&root, &dir.path().join("w/target/ridx/sessions/1-1"), None);
        let id_of = |s: &SessionIndexer| s.roots.lock().unwrap()[&root].id;
        let old = id_of(&s);
        let built =
            |id: u64| SessionBuilt { root: root.clone(), dir: dir.path().join("gone"), buffers: Vec::new(), stamp: None, report: Default::default(), index: None, epoch: 0, id };
        s.forget_unless(|_| false);
        s.note_change(&root);
        assert_ne!(id_of(&s), old);
        s.built.lock().unwrap().push(built(old));
        assert!(s.take_built().is_empty(), "the old registration's build");
        s.built.lock().unwrap().push(built(id_of(&s)));
        assert_eq!(s.take_built().len(), 1, "this one's");
    }
}
