/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A running `ridx index` in the client's status bar (LSP work-done progress), as rust-analyzer shows its own
//! indexing. In Zed a project being indexed answered nothing and showed no sign of why.

use super::protocol::{send_response, send_work_done_progress};
use serde_json::json;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How much of the end of a run's log is read for Cargo's last progress line: it is written again after each message.
const LOG_TAIL: u64 = 64 * 1024;

/// How much of the end of the log is read when the tail has no progress line, at most: the server's loop reads it
/// twice a second, and a log of several hundred megabytes would hold every request up (review of 7c295409).
const LOG_SCAN: u64 = 4 * 1024 * 1024;

/// The most of a progress line's names (`serde_derive, serde`) a root's message carries: at the width the run gives
/// Cargo (`reindex_log::index_command`), they come cut to fewer.
const BUILDING_CHARS: usize = 100;

/// How far the check of a run is, as Cargo's progress line says: the units built, all it builds, and those it builds
/// now (`serde_derive, serde`; cut short by Cargo).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Built {
    pub done: u64,
    pub all: u64,
    pub building: String,
}

/// The progress shown for the roots being indexed.
pub struct IndexProgress {
    token: Option<String>,
    shown: Vec<PathBuf>,
    /// How far the run of each root shown is, as last read.
    counts: Vec<Option<Built>>,
    /// The percentage shown under the current token.
    percentage: Option<u32>,
    /// When the counts were last read, and how often they are: the server's loop turns every 20 ms.
    looked: Option<Instant>,
    look_every: Duration,
    /// Every root indexed under the current token, to say at its end which failed.
    ran: Vec<PathBuf>,
}

impl Default for IndexProgress {
    fn default() -> Self {
        Self { token: None, shown: Vec::new(), counts: Vec::new(), percentage: None, looked: None, look_every: Duration::from_millis(500), ran: Vec::new() }
    }
}

impl IndexProgress {
    /// Brings the client's progress in line with the roots indexed now: it begins when a run starts, names the roots
    /// while they change and ends when the last run ends. `next_id` numbers the server's requests. The end names the roots
    /// whose run failed (`failed`: the error of a root's last run), so `end` alone is not read as an index loaded (prod-code,
    /// m=19837). `ended` are the runs that ended since the last call: one that started and failed between two calls never
    /// shows in `running`, and still counts (review of b3d0d293); with no progress open, it is shown begun and ended.
    /// `built` says how far the check of a root's run is ([`units_built`]): each root shows its counts and the crates
    /// being built, and the progress the percentage of all of them (in Zed it only said "Indexing" for minutes).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync<W: Write>(
        &mut self,
        writer: &mut W,
        running: Vec<PathBuf>,
        ended: Vec<PathBuf>,
        next_id: impl Fn() -> String,
        failed: impl Fn(&Path) -> Option<String>,
        built: impl Fn(&Path) -> Option<Built>,
    ) -> io::Result<()> {
        let unseen_failure = self.token.is_none() && running.is_empty() && ended.iter().any(|r| failed(r).is_some());
        // With nothing to show, the runs that ended do not belong to any progress: none is kept for a later one's end.
        let keep_ended = self.token.is_some() || !running.is_empty() || unseen_failure;
        for root in running.iter().chain(ended.iter().filter(|_| keep_ended)) {
            if !self.ran.contains(root) {
                self.ran.push(root.clone());
            }
        }
        if unseen_failure {
            let names = ended.iter().map(|r| name_of(r)).collect::<Vec<_>>().join(", ");
            self.begin(writer, &names, None, &next_id)?;
        }
        let look = running != self.shown || self.looked.is_none_or(|t| t.elapsed() >= self.look_every);
        let counts: Vec<Option<Built>> = if look {
            self.looked = Some(Instant::now());
            running.iter().map(|r| built(r)).collect()
        } else {
            self.counts.clone()
        };
        if running == self.shown && counts == self.counts && !(running.is_empty() && self.token.is_some()) {
            return Ok(());
        }
        let names = running
            .iter()
            .zip(&counts)
            .map(|(r, c)| match c {
                // The crates being built say what a count stuck at 746/747 waits for.
                Some(b) if !b.building.is_empty() => format!("{} {}/{} ({})", name_of(r), b.done, b.all, b.building),
                Some(b) => format!("{} {}/{}", name_of(r), b.done, b.all),
                None => name_of(r),
            })
            .collect::<Vec<_>>()
            .join(", ");
        // Of the units of all roots shown. A percentage shown goes back to 0 when no count is known any more (the run
        // after it starting over): a client keeps the last one it was given.
        // The counts come from a log: one out of range overflows no sum (review of 7c295409).
        let (done, all) = counts.iter().flatten().fold((0u64, 0u64), |(d, a), b| (d.saturating_add(b.done), a.saturating_add(b.all)));
        let percentage = (u128::from(done.min(all)) * 100).checked_div(u128::from(all)).map(|p| p as u32).or_else(|| self.percentage.map(|_| 0));
        match (&self.token, running.is_empty()) {
            (None, false) => self.begin(writer, &names, percentage, &next_id)?,
            (Some(token), false) => send_work_done_progress(writer, &json!(token), "report", None, Some(&names), percentage)?,
            (Some(token), true) => {
                let failures: Vec<String> = self.ran.iter().filter_map(|r| failed(r).map(|e| format!("{}: {}", name_of(r), e.lines().next().unwrap_or("")))).collect();
                let message = (!failures.is_empty()).then(|| format!("Indexing failed: {}", failures.join("; ")));
                send_work_done_progress(writer, &json!(token), "end", None, message.as_deref(), None)?;
                self.token = None;
                self.ran.clear();
            }
            (None, true) => {}
        }
        self.shown = running;
        self.counts = counts;
        self.percentage = self.token.as_ref().and(percentage);
        Ok(())
    }

    fn begin<W: Write>(&mut self, writer: &mut W, names: &str, percentage: Option<u32>, next_id: &impl Fn() -> String) -> io::Result<()> {
        let token = format!("ridx-index-{}", next_id());
        send_response(writer, &json!({ "jsonrpc": "2.0", "id": next_id(), "method": "window/workDoneProgress/create", "params": { "token": token } }))?;
        send_work_done_progress(writer, &json!(token), "begin", Some("Indexing"), Some(names), percentage)?;
        self.token = Some(token);
        Ok(())
    }
}

fn name_of(root: &Path) -> String {
    root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// How far the check of the current run of `root` is, from the last progress line of the run's log (`Building [==>  ]
/// 18/22: serde_derive`, which `reindex_log::index_command` has Cargo write). `None` before the check builds (it
/// resolves, downloads), on the direct path without Cargo, and with Mitts, which writes no such line.
pub(crate) fn units_built(root: &Path) -> Option<Built> {
    let mut log = std::fs::File::open(root.join(super::reindex_log::REINDEX_LOG)).ok()?;
    let len = log.metadata().ok()?.len();
    let mut read_from = |at: u64| {
        let mut text = Vec::new();
        log.seek(SeekFrom::Start(at)).ok()?;
        // Up to the length taken above: what Cargo writes meanwhile is read at the next look (review of 9d5cc74c).
        (&log).take(len - at).read_to_end(&mut text).ok()?;
        last_count(&String::from_utf8_lossy(&text))
    };
    // Cargo writes the line again after each message, but a crate's warnings may run past the tail before it does: the
    // percentage would drop to 0 as if the run started over. Past `LOG_SCAN` it does.
    read_from(len.saturating_sub(LOG_TAIL)).or_else(|| (len > LOG_TAIL).then(|| read_from(len.saturating_sub(LOG_SCAN))).flatten())
}

/// The last whole progress line in `text`: Cargo ends one with `\r`, so the line being written, maybe cut in its counts
/// or names, has none yet. Each line is looked at once, from the end (review of 9d5cc74c: a search from every
/// `Building` to the next line end was quadratic in a long line holding many).
fn last_count(text: &str) -> Option<Built> {
    text.split_inclusive(['\r', '\n']).rev().find_map(|line| {
        let line = line.strip_suffix('\r')?;
        let line = &line[line.find("Building")?..];
        // Past the bar: with colours the header has escapes holding `[`, never `] `.
        let (done, rest) = line[line.find("] ")? + 2..].split_once('/')?;
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let (done, all) = (done.parse::<u64>().ok()?, rest[..digits].parse::<u64>().ok()?);
        // Cargo cuts the names to its width; a line from elsewhere is cut here, as the message goes to the client twice a
        // second (review of c4b26cd8).
        let building = rest[digits..].strip_prefix(": ").unwrap_or_default().trim_end().chars().take(BUILDING_CHARS).collect();
        (all > 0 && done <= all).then_some(Built { done, all, building })
    })
}

#[cfg(test)]
#[path = "index_progress_tests.rs"]
mod tests;
