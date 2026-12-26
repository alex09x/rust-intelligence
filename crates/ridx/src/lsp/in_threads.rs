/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Work on many files at once.

/// How many of them are worth a thread.
const WORTH_A_THREAD: usize = 64;
/// As much as the first thread of a process has: texts are parsed.
const STACK: usize = 8 << 20;

/// What `of` gives for each of `items`, in their order. Several threads do it when there are many.
pub(super) fn in_threads<'i, T: Sync, R: Send>(items: &'i [T], of: impl Fn(&'i T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from).min(8);
    let mut parts = items.chunks(items.len().div_ceil(threads).max(WORTH_A_THREAD));
    let Some(first) = parts.next() else { return Vec::new() };
    let all = |part: &'i [T]| part.iter().map(&of).collect::<Vec<R>>();
    let all = &all;
    std::thread::scope(|scope| {
        let start = |part: &'i [T]| (part, std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, move || all(part)));
        let others: Vec<_> = parts.map(start).collect();
        let mut found = all(first);
        for (part, thread) in others {
            found.extend(match thread {
                Ok(thread) => thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                // There can be too many already.
                Err(_) => all(part),
            });
        }
        found
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_stays() {
        for count in [0, 1, 63, 64, 65, 1000] {
            let items: Vec<usize> = (0..count).collect();
            assert_eq!(in_threads(&items, |item| item * 2), items.iter().map(|item| item * 2).collect::<Vec<_>>(), "{count}");
        }
    }
}
