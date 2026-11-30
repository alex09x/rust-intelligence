/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! One `workspace/diagnostic/refresh` at a time.
//!
//! A check reports file by file, and a session index touches many files at once: asked once per file, the client got
//! some twenty refreshes in the same millisecond, each making it pull the diagnostics of the whole workspace again.
//! A refresh is now sent only when the client has answered the last one; one asked for meanwhile goes when that answer
//! comes, so the client still pulls after the last change. A client that never answers is asked again after
//! [`UNANSWERED`].

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long an unanswered refresh holds the next one back.
pub const UNANSWERED: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct DiagRefresh {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The id of the refresh the client has not answered yet, and when it went.
    outstanding: Option<(String, Instant)>,
    /// A refresh was asked for while one was outstanding.
    wanted: bool,
}

impl DiagRefresh {
    /// The id to send a refresh under now, or `None` when one is outstanding (it is then sent on its answer).
    pub fn request(&self, next_id: impl FnOnce() -> String) -> Option<String> {
        self.request_at(Instant::now(), next_id)
    }

    pub(crate) fn request_at(&self, now: Instant, next_id: impl FnOnce() -> String) -> Option<String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, sent)) = &state.outstanding {
            if now.duration_since(*sent) < UNANSWERED {
                state.wanted = true;
                return None;
            }
        }
        let id = next_id();
        state.outstanding = Some((id.clone(), now));
        state.wanted = false;
        Some(id)
    }

    /// The id of the refresh asked for while one went unanswered for [`UNANSWERED`], checked on every pass of the
    /// server loop, so it goes though nothing else is reported (review of PR #15).
    pub fn due(&self, next_id: impl FnOnce() -> String) -> Option<String> {
        self.due_at(Instant::now(), next_id)
    }

    pub(crate) fn due_at(&self, now: Instant, next_id: impl FnOnce() -> String) -> Option<String> {
        let wanted = self.state.lock().unwrap_or_else(|e| e.into_inner()).wanted;
        if !wanted {
            return None;
        }
        self.request_at(now, next_id)
    }

    /// The client answered `id`: the id of the refresh asked for meanwhile, if one was.
    pub fn answered(&self, id: &str, next_id: impl FnOnce() -> String) -> Option<String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.outstanding.as_ref().is_none_or(|(sent, _)| sent != id) {
            return None;
        }
        state.outstanding = None;
        if !std::mem::take(&mut state.wanted) {
            return None;
        }
        let id = next_id();
        state.outstanding = Some((id.clone(), Instant::now()));
        Some(id)
    }
}

/// The `workspace/diagnostic/refresh` request sent under `id`.
pub fn message(id: String) -> serde_json::Value {
    serde_json::json!({ "jsonrpc": "2.0", "method": "workspace/diagnostic/refresh", "id": id, "params": {} })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> impl FnMut() -> String {
        let mut n = 0;
        move || {
            n += 1;
            format!("r{n}")
        }
    }

    #[test]
    fn test_twenty_files_reported_at_once_send_one_refresh_and_one_after_its_answer() {
        let r = DiagRefresh::default();
        let mut next = ids();
        let now = Instant::now();
        let sent: Vec<String> = (0..20).filter_map(|_| r.request_at(now, &mut next)).collect();
        assert_eq!(sent, vec!["r1".to_string()]);
        assert_eq!(r.answered("r1", &mut next).as_deref(), Some("r2"), "the files reported meanwhile get one refresh");
        assert_eq!(r.answered("r2", &mut next), None, "nothing more was asked for");
        assert_eq!(r.request_at(now, &mut next).as_deref(), Some("r3"));
    }

    #[test]
    fn test_an_answer_to_another_request_does_not_release_the_refresh() {
        let r = DiagRefresh::default();
        let mut next = ids();
        let now = Instant::now();
        assert!(r.request_at(now, &mut next).is_some());
        assert!(r.request_at(now, &mut next).is_none());
        assert_eq!(r.answered("ridx-refresh-77", &mut next), None);
        assert!(r.request_at(now, &mut next).is_none(), "r1 is still outstanding");
    }

    #[test]
    fn test_a_refresh_held_back_goes_after_the_wait_with_nothing_more_reported() {
        let r = DiagRefresh::default();
        let mut next = ids();
        let now = Instant::now();
        assert_eq!(r.due_at(now, &mut next), None, "nothing asked for");
        assert_eq!(r.request_at(now, &mut next).as_deref(), Some("r1"));
        assert_eq!(r.due_at(now + UNANSWERED, &mut next), None, "nothing was held back");
        assert!(r.request_at(now, &mut next).is_none());
        assert_eq!(r.due_at(now + UNANSWERED / 2, &mut next), None, "r1 may still be answered");
        assert_eq!(r.due_at(now + UNANSWERED, &mut next).as_deref(), Some("r2"));
        assert_eq!(r.due_at(now + UNANSWERED * 3, &mut next), None, "sent once");
    }

    #[test]
    fn test_a_client_that_never_answers_is_asked_again_after_the_wait() {
        let r = DiagRefresh::default();
        let mut next = ids();
        let now = Instant::now();
        assert_eq!(r.request_at(now, &mut next).as_deref(), Some("r1"));
        assert!(r.request_at(now + UNANSWERED / 2, &mut next).is_none());
        assert_eq!(r.request_at(now + UNANSWERED, &mut next).as_deref(), Some("r2"));
    }
}
