/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Line correspondence between a baseline text and the live buffer edited from it.

/// Which lines of a baseline text (the text an index or a diagnostic run was built from) still
/// stand in the live buffer. The longest common prefix and the longest common suffix of lines map
/// one to one and are textually identical. Between them, where the edits are, unchanged lines still
/// map when the edits leave several hunks (an import added at the top and a line in a test below):
/// lines that occur once in each text anchor the match, in order, and the identical lines next to an
/// anchor follow it. Lines with no counterpart (added, removed, changed) map to nothing. The map is
/// computed once from both texts and answers any number of line lookups; the per-line functions
/// in `mapping` are its single-line form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineMap {
    prefix: usize,
    suffix: usize,
    baseline_len: usize,
    live_len: usize,
    /// For each baseline line between prefix and suffix, its live line (1-based), 0 for none.
    mid_to_live: Vec<u32>,
    /// For each live line between prefix and suffix, its baseline line (1-based), 0 for none.
    mid_to_baseline: Vec<u32>,
    /// The lines that were edited, each with the one it became, both 1-based and in order.
    changed: Vec<(u32, u32)>,
}

impl LineMap {
    pub fn new(baseline_text: &str, live_text: &str) -> Self {
        let baseline: Vec<&str> = baseline_text.lines().collect();
        let live: Vec<&str> = live_text.lines().collect();
        let mut prefix = 0;
        while prefix < baseline.len() && prefix < live.len() && baseline[prefix] == live[prefix] {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < baseline.len() - prefix && suffix < live.len() - prefix && baseline[baseline.len() - 1 - suffix] == live[live.len() - 1 - suffix] {
            suffix += 1;
        }
        let (b_mid, l_mid) = (&baseline[prefix..baseline.len() - suffix], &live[prefix..live.len() - suffix]);
        let (mut mid_to_live, mut mid_to_baseline) = (vec![0u32; b_mid.len()], vec![0u32; l_mid.len()]);
        let (mut changed, mut from) = (Vec::new(), (0, 0));
        for (b, l) in super::line_anchors::matched_lines(b_mid, l_mid).into_iter().chain([(b_mid.len(), l_mid.len())]) {
            let edited = super::changed_lines::changed_lines(&b_mid[from.0..b], &l_mid[from.1..l]);
            changed.extend(edited.into_iter().map(|(x, y)| ((prefix + from.0 + x + 1) as u32, (prefix + from.1 + y + 1) as u32)));
            if b < b_mid.len() {
                mid_to_live[b] = (prefix + l + 1) as u32;
                mid_to_baseline[l] = (prefix + b + 1) as u32;
            }
            from = (b + 1, l + 1);
        }
        Self { prefix, suffix, baseline_len: baseline.len(), live_len: live.len(), mid_to_live, mid_to_baseline, changed }
    }

    /// Live line (1-based) of a baseline line, `None` when the edit removed or changed it.
    pub fn to_live(&self, baseline_line: u32) -> Option<u32> {
        Self::project(baseline_line, self.prefix, self.suffix, self.baseline_len, self.live_len, &self.mid_to_live)
    }

    /// Live line of a baseline line; of one the edit changed, the line that it became. For one that is gone, the line that is as far
    /// below the nearest known one above it.
    pub fn near_live(&self, baseline_line: u32) -> u32 {
        let changed = |line: u32| self.changed.binary_search_by_key(&line, |&(line, _)| line).ok().map(|at| self.changed[at].1);
        near(baseline_line, |line| self.to_live(line).or_else(|| changed(line)))
    }

    /// Baseline line of a live line; of one that was edited, the line that it was. For a new one, the line that is as far below the
    /// nearest known one above it.
    pub fn near_baseline(&self, live_line: u32) -> u32 {
        let changed = |line: u32| self.changed.binary_search_by_key(&line, |&(_, line)| line).ok().map(|at| self.changed[at].0);
        near(live_line, |line| self.to_baseline(line).or_else(|| changed(line)))
    }

    /// Baseline line (1-based) of a live line, `None` when the line is new or changed.
    pub fn to_baseline(&self, live_line: u32) -> Option<u32> {
        Self::project(live_line, self.prefix, self.suffix, self.live_len, self.baseline_len, &self.mid_to_baseline)
    }

    fn project(line: u32, prefix: usize, suffix: usize, from_len: usize, to_len: usize, mid: &[u32]) -> Option<u32> {
        let idx = line.saturating_sub(1) as usize;
        if idx >= from_len {
            return None;
        }
        if idx < prefix {
            return Some(line);
        }
        if idx >= from_len - suffix {
            let offset_from_end = from_len - 1 - idx;
            return Some((to_len - offset_from_end) as u32);
        }
        mid.get(idx - prefix).copied().filter(|&l| l > 0)
    }
}

/// The line that `known` has for `line`, or for the nearest one above it that it has one for, as far below that.
fn near(line: u32, known: impl Fn(u32) -> Option<u32>) -> u32 {
    let found = (1..=line).rev().find_map(|above| Some((above, known(above)?)));
    found.map_or(line, |(above, other)| other + (line - above))
}
