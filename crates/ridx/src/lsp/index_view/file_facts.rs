/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the text of each file of a workspace tells of itself: its conditions, its `mod` lines and the macros that it calls. That is kept while the file
//! has the text, so after an index run only the files that changed are read.

use super::conditions::{conditions_in, conditions_of_macros, Condition, Macros};
use crate::lsp::editing::declared_files::{named_in, Named};
use crate::lsp::in_threads::in_threads;
use ridx_format::is_source_of;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

pub(super) struct Facts {
    /// The hash that the index has of the text, or 0 for another text.
    hash: u64,
    pub conditions: BTreeSet<Condition>,
    /// The conditions that its macros put around what they are called with.
    pub macros: Macros,
    pub named: Arc<Named>,
    /// The names in front of a `!`, with those of the macros that it calls.
    calls: HashSet<String>,
}

impl Facts {
    fn of(hash: u64, text: &str) -> Self {
        Self { hash, conditions: conditions_in(text), macros: conditions_of_macros(text), named: Arc::new(named_in(text)), calls: calls_in(text) }
    }

    pub fn has_call_of(&self, macros: &Macros) -> bool {
        macros.keys().any(|name| self.calls.contains(name))
    }
}

#[derive(Default)]
pub(super) struct FileFacts(HashMap<String, Facts>);

impl FileFacts {
    /// Reads those of `sources` that are not known to have the same text. Each comes with the hash of the text that the index has, or 0 when it has
    /// another one.
    pub fn read(&mut self, sources: &[(String, u64)]) {
        let mut before = std::mem::take(&mut self.0);
        let (known, new): (Vec<_>, Vec<_>) = sources.iter().partition(|(file, hash)| *hash != 0 && before.get(file).is_some_and(|facts| facts.hash == *hash));
        self.0 = known.into_iter().filter_map(|(file, _)| before.remove_entry(file)).collect();
        let found = in_threads(&new, |(file, hash)| {
            let text = std::fs::read_to_string(file).ok()?;
            // It can have been written a moment ago.
            let hash = if is_source_of(*hash, text.as_bytes()) { *hash } else { 0 };
            Some((file.clone(), Facts::of(hash, &text)))
        });
        self.0.extend(found.into_iter().flatten());
    }

    pub fn get(&self, file: &str) -> Option<&Facts> {
        self.0.get(file)
    }
}

fn calls_in(text: &str) -> HashSet<String> {
    let name_before = |at: usize| {
        let before = text[..at].trim_end();
        let start = before.rfind(|c: char| !c.is_alphanumeric() && c != '_').map_or(0, |at| at + before[at..].chars().next().map_or(0, char::len_utf8));
        (start < before.len()).then(|| before[start..].to_string())
    };
    text.match_indices('!').filter(|(at, _)| !text[at + 1..].starts_with('=')).filter_map(|(at, _)| name_before(at)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ridx_format::normalized_source_hash;

    #[test]
    fn a_file_is_read_again_when_it_has_another_text() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let (one, two) = (file("one.rs"), file("two.rs"));
        let (first, second) = ("#[cfg(unix)]\nmod a;\ncfg_net! { mod b; }\n", "mod c;\nfn d() -> bool { !a != b }\n");
        let macros: Macros = [("cfg_net".to_string(), BTreeSet::new())].into();
        let told = |facts: &FileFacts, file: &str| facts.get(file).map(|of| (of.conditions.len(), of.has_call_of(&macros), format!("{:?}", of.named)));
        let write = |file: &str, text: &str| std::fs::write(file, text).unwrap();
        let hash = |text: &str| normalized_source_hash(text.as_bytes());
        write(&one, first);
        write(&two, second);
        let mut facts = FileFacts::default();
        facts.read(&[(one.clone(), hash(first)), (two.clone(), 0)]);
        assert_eq!(told(&facts, &one).map(|(conditions, has_call, _)| (conditions, has_call)), Some((1, true)));
        assert_eq!(told(&facts, &two).map(|(conditions, has_call, _)| (conditions, has_call)), Some((0, false)));
        let known = told(&facts, &one);
        // One that has the text which was indexed is not read again, and one with another text is.
        std::fs::remove_file(&one).unwrap();
        write(&two, first);
        facts.read(&[(one.clone(), hash(first)), (two.clone(), 0)]);
        assert_eq!([told(&facts, &one), told(&facts, &two)], [known.clone(), known]);
        // The index has another text of it now, and the file is gone.
        facts.read(&[(one.clone(), hash(second))]);
        assert!(facts.get(&one).is_none() && facts.get(&two).is_none());
    }
}
