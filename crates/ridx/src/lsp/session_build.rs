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
use crate::indexer::session::{BUSY, LIBRARIES_GONE};

impl SessionIndexer {
    /// Asks `run` for a run of `ridx index` on each root whose last build found libraries of the index gone, with whether
    /// one was asked for since a session was last built. Without a run the build failed for good.
    pub(crate) fn restore_libraries(&self, run: impl Fn(&Path, bool) -> bool) {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        for (root, st) in roots.iter_mut().filter(|(_, st)| st.lost) {
            st.lost = false;
            let runs = run(root, st.restoring);
            st.restoring |= runs;
            st.failure = (!runs).then(|| LIBRARIES_GONE.into());
        }
    }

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
                let built_one = result.is_ok();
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
                    st.restoring &= !built_one;
                    if st.epoch == epoch && failure.as_deref() == Some(BUSY) {
                        st.changed_at.get_or_insert_with(Instant::now);
                    } else if st.epoch == epoch && st.changed_at.is_none() {
                        st.lost = failure.as_deref() == Some(LIBRARIES_GONE);
                        st.failure = failure.filter(|_| !st.lost);
                    }
                }
            });
        }
        retire
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session of a crate compiled against a library that is gone asks for a run, once: when that one leaves it missing,
    /// the session has failed.
    #[test]
    fn test_one_run_is_asked_for_when_a_library_is_gone() {
        if crate::indexer::driver::find_driver_binary().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (source, base) = (root.join("lib.rs"), root.join("target/ridx"));
        std::fs::create_dir_all(base.join("variants/dev-1/.deps")).unwrap();
        std::fs::write(&source, "").unwrap();
        std::fs::write(base.join("ridx_manifest.json"), r#"{"variant_dir":"variants/dev-1"}"#).unwrap();
        let unit = serde_json::json!({ "compiler_args": ["rustc", "lib.rs", "--extern", "b=libb.rmeta"], "own_sources": [source] });
        std::fs::write(base.join("variants/dev-1/.deps/a-1.json"), unit.to_string()).unwrap();

        let sessions = SessionIndexer::default();
        // What a request for the diagnostics of the buffer asks of `run`, and the failure it leaves.
        let request = |run: bool| {
            sessions.want(&source, &root);
            let started = Instant::now();
            while sessions.state_of(&root).0 {
                assert!(started.elapsed() < Duration::from_secs(60));
                sessions.start_due(|_| vec![Snapshot { key: "lib.rs".into(), path: source.clone(), text: "fn a() {}".into(), instance: 1 }]);
                std::thread::sleep(Duration::from_millis(5));
            }
            let asked = std::cell::RefCell::new(Vec::new());
            sessions.restore_libraries(|root, before| {
                asked.borrow_mut().push((root.to_path_buf(), before));
                run
            });
            (asked.into_inner(), sessions.activity(&root).1)
        };
        assert_eq!(request(true), (vec![(root.clone(), false)], None));
        assert!(crate::indexer::direct::libraries::asked_for_cargo(&base).is_some_and(|why| why.contains("libb.rmeta")), "the run goes to Cargo");
        assert_eq!(request(false), (vec![(root.clone(), true)], Some(LIBRARIES_GONE.to_string())));
    }
}
