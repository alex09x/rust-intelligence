/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Self:: qualifier resolution to enclosing impl and trait owners.

pub mod scan;
pub mod types;

pub use scan::*;
pub use types::*;

use ridx_format::{DefKind, WorkspaceIndex};
use std::collections::HashSet;

/// The complete path of the type or trait `name`, written in `file`; `name` itself when the index does not have it.
pub(crate) fn path_written_in(ws: &WorkspaceIndex, file: &str, name: &str) -> String {
    ws.resolve_qualifier(file, name).map_or(name.into(), |def| ws.full_path(&def)).into_owned()
}

/// Adds the trait with the complete path `path` and its supertraits to `owners`.
pub(crate) fn collect_trait_and_supertraits(ws: &WorkspaceIndex, path: &str, owners: &mut Vec<String>, seen: &mut HashSet<String>, depth: usize) {
    let path = super::owner_completion::base_trait_path(path);
    if depth > 4 || path.is_empty() || !seen.insert(path.to_string()) {
        return;
    }
    owners.push(path.to_string());

    // 1. Fast path: resolve supertraits from index deref graph
    let indexed_supertraits = ws.resolve_deref_chain_canonical(path, 4);
    for st in &indexed_supertraits {
        if seen.insert(st.clone()) {
            owners.push(st.clone());
        }
    }

    // 2. Fallback to lexical source parse only if no indexed supertraits found
    if indexed_supertraits.is_empty() {
        if let Some(def) = ws.find_definition_by_path(path).filter(|def| def.kind == DefKind::Trait) {
            let abs_file = def.resolved_path();
            let file = abs_file.to_str().unwrap_or(def.file);
            for name in super::scope_cache::get_or_resolve_trait_supertraits(file, def.start_line) {
                collect_trait_and_supertraits(ws, &path_written_in(ws, file, &name), owners, seen, depth + 1);
            }
        }
    }
}

/// Resolves owner candidates for `Self::` completion within the lexical scope of `file:line`.
pub fn resolve_self_owners(ws: &WorkspaceIndex, file: &str, line_1based: u32, line_slice: &str, overlay_text: Option<&str>) -> Option<Vec<String>> {
    let scopes = super::scope_cache::get_or_parse_file_scopes(file, overlay_text)?;
    let cursor_byte = scopes.cursor_byte(line_1based, line_slice);
    let scope = scopes.find_enclosing_scope(cursor_byte)?;
    let mut owners = Vec::new();
    let mut seen = HashSet::new();

    match scope {
        EnclosingScope::Impl { trait_name, type_name } => {
            if let Some(tname) = trait_name {
                collect_trait_and_supertraits(ws, &path_written_in(ws, file, &tname), &mut owners, &mut seen, 0);
            }
            let path = path_written_in(ws, file, &type_name);
            if !path.is_empty() && seen.insert(path.clone()) {
                owners.push(path);
            }
        }
        EnclosingScope::Trait { trait_name, supertraits } => {
            for name in std::iter::once(&trait_name).chain(&supertraits) {
                collect_trait_and_supertraits(ws, &path_written_in(ws, file, name), &mut owners, &mut seen, 0);
            }
        }
        EnclosingScope::Other => return None,
    }

    if owners.is_empty() {
        None
    } else {
        Some(owners)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_impl_headers() {
        let h1 = "impl<I: Iterator<Item: EntityEquivalent>> Iterator for UniqueEntityIter<I>";
        assert_eq!(parse_header(h1), EnclosingScope::Impl { trait_name: Some("Iterator".to_string()), type_name: "UniqueEntityIter".to_string() });

        let h2 = "impl<K: EntityEquivalent + Hash, V> Slice<K, V>";
        assert_eq!(parse_header(h2), EnclosingScope::Impl { trait_name: None, type_name: "Slice".to_string() });

        let h3 = "unsafe impl<D: ReadOnlyQueryData + 'static, F: QueryFilter + 'static> QueryData for NestedQuery<D, F>";
        assert_eq!(parse_header(h3), EnclosingScope::Impl { trait_name: Some("QueryData".to_string()), type_name: "NestedQuery".to_string() });

        let h4 = "impl<T: Component> ContiguousQueryData for Ref<'_, T>";
        assert_eq!(parse_header(h4), EnclosingScope::Impl { trait_name: Some("ContiguousQueryData".to_string()), type_name: "Ref".to_string() });
    }

    #[test]
    fn test_parse_trait_headers() {
        let h1 = "pub trait ContiguousQueryData: ArchetypeQueryData + IterQueryData";
        assert_eq!(
            parse_header(h1),
            EnclosingScope::Trait { trait_name: "ContiguousQueryData".to_string(), supertraits: vec!["ArchetypeQueryData".to_string(), "IterQueryData".to_string()] }
        );

        let h2 = "pub trait EntitySet";
        assert_eq!(parse_header(h2), EnclosingScope::Trait { trait_name: "EntitySet".to_string(), supertraits: vec![] });
    }

    #[test]
    fn test_find_enclosing_scope_nested() {
        let code = r#"
impl MyStruct {
    pub fn do_something(&self) {
        unsafe {
            Self::
        }
    }
}
"#;
        let scope = find_enclosing_scope(code, 5, "            Self::");
        assert_eq!(scope, Some(EnclosingScope::Impl { trait_name: None, type_name: "MyStruct".to_string() }));
    }

    #[test]
    fn test_find_enclosing_scope_signature_before_brace() {
        let code = r#"
impl<I: Iterator> Iterator for UniqueEntityIter<I> {
    type Item = I::Item;

    fn reduce<F>(self, f: F) -> Option<Self::
"#;
        let scope = find_enclosing_scope(code, 5, "    fn reduce<F>(self, f: F) -> Option<Self::");
        assert_eq!(scope, Some(EnclosingScope::Impl { trait_name: Some("Iterator".to_string()), type_name: "UniqueEntityIter".to_string() }));
    }

    #[test]
    fn test_find_enclosing_scope_multiline_impl() {
        let code = r#"
unsafe impl<D: ReadOnlyQueryData + 'static, F: QueryFilter + 'static> QueryData
    for NestedQuery<D, F>
{
    unsafe fn fetch<'w, 's>(
        state: &'s Self::
"#;
        let scope = find_enclosing_scope(code, 6, "        state: &'s Self::");
        assert_eq!(scope, Some(EnclosingScope::Impl { trait_name: Some("QueryData".to_string()), type_name: "NestedQuery".to_string() }));
    }

    #[test]
    fn test_find_enclosing_scope_trait_body() {
        let code = r#"
pub trait EntitySet {
    type Item;
    fn get(&self) -> Option<Self::
}
"#;
        let scope = find_enclosing_scope(code, 4, "    fn get(&self) -> Option<Self::");
        assert_eq!(scope, Some(EnclosingScope::Trait { trait_name: "EntitySet".to_string(), supertraits: vec![] }));
    }
}
