/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What std calls the modules and items of core and alloc that it exports.

use super::WorkspaceIndex;
use crate::reader::IndexReader;
use std::collections::HashMap;

/// The paths through std by those that the same modules and items have in core and alloc. The shard of std has each `pub
/// use` of them as a definition with the path of the original for a signature.
#[derive(Debug, Default)]
pub struct StdNames<'a>(HashMap<&'a str, &'a str>);

impl WorkspaceIndex {
    pub fn std_names(&self) -> StdNames<'_> {
        self.readers_for_crate_fast("std").first().map_or_else(StdNames::default, |&idx| StdNames::of(&self.readers[idx]))
    }
}

impl<'a> StdNames<'a> {
    fn of<B: AsRef<[u8]>>(std: &'a IndexReader<B>) -> Self {
        let mut names = HashMap::new();
        for def in std.definitions().iter().filter(|def| def.is_reexport()) {
            let (path, original) = (std.get_str(def.path_offset()), std.get_str(def.sig_offset()));
            // The prelude has its items at their own paths too, and a renamed one has another name to import.
            if path.starts_with("std::prelude::") || path.rsplit("::").next() != original.rsplit("::").next() {
                continue;
            }
            let shortest = names.entry(original).or_insert(path);
            if path.len() < shortest.len() {
                *shortest = path;
            }
        }
        Self(names)
    }

    /// The path through std of the module or item at `original`, as core or alloc declares it.
    pub fn of_item(&self, original: &str) -> Option<&'a str> {
        self.0.get(original).copied()
    }

    /// The path through std of what is at `path` in core or alloc, when it is in a module that std exports as a whole.
    pub fn through_module(&self, path: &str) -> Option<String> {
        let mut module = path;
        loop {
            (module, _) = module.rsplit_once("::")?;
            if let Some(through_std) = self.of_item(module) {
                return Some(format!("{through_std}{}", &path[module.len()..]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::cursor_precedence_tests::def;
    use crate::writer::{IndexWriter, RawDefinition};
    use crate::DefKind;

    #[test]
    fn an_item_of_core_or_alloc_is_found_through_std() {
        let mut writer = IndexWriter::new("std", "1.0.0");
        let exported = [
            ("std::iter", "core::iter", DefKind::Mod),
            ("std::sync::atomic", "core::sync::atomic", DefKind::Mod),
            ("std::sync::Arc", "alloc::sync::Arc", DefKind::Struct),
            ("std::prelude::v1::Vec", "alloc::vec::Vec", DefKind::Struct),
            ("std::prelude::v1::Arc", "alloc::sync::Arc", DefKind::Struct),
            ("std::io::ErrorKind", "core::io::error::ErrorKind", DefKind::Enum),
            ("std::Renamed", "core::hint::Named", DefKind::Struct),
        ];
        for (line, (path, original, kind)) in (1..).zip(exported) {
            let alias = def(line, kind, path.rsplit("::").next().unwrap(), (line, 1, line, 9));
            writer.add_reexport_with_owners(RawDefinition { path: path.to_string(), signature: Some(original.to_string()), ..alias }, Vec::new());
        }
        let own = def(20, DefKind::Struct, "Mutex", (20, 1, 20, 9));
        writer.add_definition(RawDefinition { path: "std::sync::Mutex".to_string(), ..own });
        let mut bytes = std::io::Cursor::new(Vec::new());
        writer.write_to(&mut bytes).unwrap();
        let std = IndexReader::from_buffer(bytes.into_inner()).unwrap();
        let names = StdNames::of(&std);

        assert_eq!(names.of_item("alloc::sync::Arc"), Some("std::sync::Arc"));
        assert_eq!(names.of_item("core::io::error::ErrorKind"), Some("std::io::ErrorKind"));
        assert_eq!(names.of_item("core::iter"), Some("std::iter"));
        assert_eq!(names.through_module("core::iter::Iterator").as_deref(), Some("std::iter::Iterator"));
        assert_eq!(names.through_module("core::sync::atomic::AtomicBool").as_deref(), Some("std::sync::atomic::AtomicBool"));
        for unknown in ["alloc::vec::Vec", "core::hint::Named", "core::sync::Exclusive", "std::sync::Mutex", "core"] {
            assert_eq!((names.of_item(unknown), names.through_module(unknown)), (None, None), "{unknown}");
        }
    }
}
