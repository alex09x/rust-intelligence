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

impl SessionIndexer {
    pub(crate) fn activity(&self, root: &Path) -> (bool, Option<String>) {
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = roots.get(root) else { return (false, None) };
        if st.building || st.changed_at.is_some() {
            return (true, None);
        }
        let pending = self.built.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|b| b.id == st.id && b.epoch == st.epoch);
        (pending, st.failure.clone())
    }

    /// Starts the build of every root whose buffers have been quiet long enough, with `edited(root)`: the edited
    /// buffers of that root. Returns the roots with no edited buffer left whose session index answers or is being
    /// built: they go back to the published index, and a build in flight is dropped (review of ca0c1ec7: a buffer
    /// reverted or closed kept answering from its discarded text).
    pub fn start_due(&self, edited: impl Fn(&Path) -> Vec<Snapshot>) -> Vec<PathBuf> {
        let mut retire = Vec::new();
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        for (root, st) in roots.iter_mut() {
            if std::mem::take(&mut st.discard) {
                retire.push(root.clone());
                continue;
            }
            if !st.changed_at.is_some_and(|t| t.elapsed() >= QUIET) {
                continue;
            }
            st.failure = None;
            let buffers = edited(root);
            if st.building {
                // The edit waits for the build in flight, unless nothing is edited any more: then that build is dropped.
                if buffers.is_empty() {
                    st.changed_at = None;
                    st.epoch += 1;
                    retire.push(root.clone());
                }
                continue;
            }
            st.changed_at = None;
            if buffers.is_empty() {
                // Also a build done but not loaded yet is of a text nobody edits any more (review of 11310378).
                st.epoch += 1;
                if st.current.is_some() {
                    retire.push(root.clone());
                }
                continue;
            }
            st.building = true;
            if !std::mem::replace(&mut st.swept, true) {
                crate::lsp::session_loop::sweep_ended_servers(&root.join("target/ridx/sessions"));
            }
            let n = {
                let mut c = self.count.lock().unwrap_or_else(|e| e.into_inner());
                *c += 1;
                *c
            };
            let dir = root.join("target/ridx/sessions").join(format!("{}-{n}", std::process::id()));
            let (epoch, id, stamp) = (st.epoch, st.id, published_stamp(root));
            let (root, roots, built) = (root.clone(), Arc::clone(&self.roots), Arc::clone(&self.built));
            std::thread::spawn(move || {
                let started = Instant::now();
                let texts: Vec<(PathBuf, String)> = buffers.iter().map(|b| (b.path.clone(), b.text.clone())).collect();
                let result = crate::indexer::session::build_session_index(&root, &dir, &texts);
                let msg = match &result {
                    Ok(_) => format!("session index of {} ({} buffer(s)) in {:.0} ms", root.display(), buffers.len(), started.elapsed().as_secs_f64() * 1000.0),
                    Err(e) => format!("no session index of {}: {e}", root.display()),
                };
                crate::lsp::logger::log_info(&msg);
                // Keep the job busy until its result is queued. Opening a large index
                // can outlast several turns of the server loop.
                let failure = match result {
                    Ok(out) => {
                        let opened = ridx_format::WorkspaceIndex::open(&out.dir);
                        let failure = opened.as_ref().err().map(|e| format!("could not load the session index: {e}"));
                        let ready = SessionBuilt { root: root.clone(), dir: out.dir, buffers, stamp, report: out.report, index: opened.ok(), epoch, id };
                        built.lock().unwrap_or_else(|e| e.into_inner()).push(ready);
                        failure
                    }
                    Err(why) => {
                        let _ = std::fs::remove_dir_all(&dir);
                        Some(why)
                    }
                };
                if let Some(st) = roots.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&root).filter(|st| st.id == id) {
                    st.building = false;
                    if st.epoch == epoch && failure.as_deref() == Some(crate::indexer::session::BUSY) {
                        st.changed_at.get_or_insert_with(Instant::now);
                    } else if st.epoch == epoch && st.changed_at.is_none() {
                        st.failure = failure;
                    }
                }
            });
        }
        retire
    }
}
