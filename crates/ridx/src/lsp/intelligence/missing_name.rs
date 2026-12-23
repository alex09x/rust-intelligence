/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The imports that mend rustc's "cannot find type `Widget` in this scope": the quick fix of that error.

use super::completion_import::{import_path, is_importable, ImportCache, PRELUDE};
use crate::overlay::OverlayManager;
use ridx_format::{is_type_or_module, raw_names, DefKind, WorkspaceIndex};

/// What rustc did not find, in its words (`type`, `function, tuple struct or tuple variant`), and the name of it as the
/// index spells it. `None` when it looked in a module or a crate (``cannot find function `zero` in module `inner` ``),
/// where no import helps.
fn wanted(message: &str) -> Option<(&str, &str)> {
    let (what, rest) = message.split_once("cannot find ")?.1.split_once(" `")?;
    let (name, place) = rest.split_once('`')?;
    place.starts_with(" in this scope").then_some((what, raw_names::of_token(name)))
}

/// Whether an item of `kind` can be what rustc looked for.
fn is_a(kind: DefKind, what: &str) -> bool {
    let is_among = |words: &[&str]| words.iter().any(|word| what.starts_with(word));
    match kind {
        DefKind::Macro => what.contains("macro"),
        DefKind::Trait => is_among(&["trait", "type"]),
        DefKind::Mod => is_among(&["module"]),
        DefKind::Struct => !what.contains("macro") && !is_among(&["trait", "module"]),
        _ if is_type_or_module(kind) => is_among(&["type", "struct"]),
        _ => is_among(&["function", "value", "unit struct"]),
    }
}

/// The paths a `use` at byte `cursor` of `file` can bring in the name by that rustc misses there.
pub(crate) fn imports_for(message: &str, ws: &WorkspaceIndex, overlays: &OverlayManager, file: &str, cursor: usize) -> Vec<String> {
    let Some((what, name)) = wanted(message) else { return Vec::new() };
    let current_crate = ws.crate_name_for_file(file);
    let (level, mut beside) = {
        let live = crate::lsp::navigation::live_db_for(ws);
        let mut live = live.lock().unwrap_or_else(|e| e.into_inner());
        let level = live.module_level(ws, file, cursor as u32, Some(overlays));
        (level, live.items_beside(ws, file, cursor as u32, name, Some(overlays)).unwrap_or_default())
    };
    let mut cache = ImportCache::for_file(ws, file, level);
    beside.retain(|(_, kind)| is_a(*kind, what) && !cache.is_name_taken(name, *kind));
    let mut paths: Vec<String> = beside.into_iter().map(|(path, _)| path).collect();
    for s in ws.exact_symbols_by_name(name) {
        // The index has the items of the file itself as they were before the change that lost the name.
        if s.resolved_path().to_str() == Some(file) || !is_a(s.kind, what) || !is_importable(ws, &s) || cache.is_name_taken(s.name, s.kind) {
            continue;
        }
        paths.extend(import_path(&s, current_crate, file, ws, &mut cache).filter(|path| !path.starts_with(PRELUDE)));
    }
    // The standard library's first, as in the list of completions, then the shortest.
    paths.sort_by_key(|path| (!path.trim_start_matches("::").starts_with("std::"), path.matches("::").count(), path.clone()));
    paths.dedup();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_rustc_misses_is_read_from_its_words() {
        assert_eq!(wanted("cannot find type `HashMap` in this scope"), Some(("type", "HashMap")));
        assert_eq!(wanted("cannot find type `HashMap` in this scope\nnot found in this scope"), Some(("type", "HashMap")));
        assert_eq!(wanted("cannot find function, tuple struct or tuple variant `Pair` in this scope"), Some(("function, tuple struct or tuple variant", "Pair")));
        assert_eq!(
            ["r#gen", "r#type"].map(|name| wanted(&format!("cannot find macro `{name}` in this scope")).map(|(_, name)| name.to_string())),
            [Some("gen".into()), Some("r#type".into())]
        );
        for elsewhere in ["cannot find function `zero` in module `inner`", "cannot find `Zero` in `inner`", "cannot find function `zero` in crate `base`", "unused variable: `a`"] {
            assert_eq!(wanted(elsewhere), None, "{elsewhere}");
        }
        assert!(is_a(DefKind::Struct, "struct, variant or union type") && is_a(DefKind::Struct, "function, tuple struct or tuple variant"));
        assert!(is_a(DefKind::Macro, "derive macro") && !is_a(DefKind::Macro, "type") && !is_a(DefKind::Struct, "macro"));
        assert!(is_a(DefKind::Mod, "module or crate") && !is_a(DefKind::Fn, "type") && is_a(DefKind::Const, "value"));
    }
}
