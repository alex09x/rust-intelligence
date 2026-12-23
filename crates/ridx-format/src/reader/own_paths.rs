/*
 * rust-intelligence — Compiler-backed, mmap-indexed code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The paths a shard has for the items of its own crate.
//!
//! An item is written from the root of its crate (`de::Visitor`), unless the item at the root is named like a crate:
//! this one, or one it is compiled with. Then it and everything in it is written in full, `config::config::load` in the
//! crate `config` and `app::config::load` in a crate `app` that uses `config` and has a module of that name. A library
//! and its tests are compiled with different crates, so two shards of one crate can write an item differently: ask the
//! shard the path is looked up in. The shards of the standard library write every path in full, that of their root too.

use std::borrow::Cow;

use super::IndexReader;
use crate::format::{DefEntry, DefKind};
use crate::item_path;

impl<B: AsRef<[u8]>> IndexReader<B> {
    /// Whether the item `name` at the root of this crate is written in full, because a crate has the name too or because
    /// all of them are.
    pub fn writes_in_full(&self, name: &str) -> bool {
        name == self.crate_name() || self.definition_index_by_path(&format!("{}::{name}", self.crate_name())).is_some() || self.writes_all_in_full()
    }

    /// Whether this is a shard of the standard library. It has no item for an unstable module (`core::io`), only for what
    /// is stable in it.
    fn writes_all_in_full(&self) -> bool {
        self.definitions_at_path(self.crate_name()).any(|(_, def)| DefKind::from(def.kind) == DefKind::Mod)
    }

    /// `path`, written by the shard of any crate, as this shard writes it: `Stats::new` for `app::Stats::new` in `app`. The
    /// name of the crate alone stays: the shard has its root under the empty path.
    pub fn recorded<'a>(&self, path: &'a str) -> Cow<'a, str> {
        let (mut recorded, mut copied) = (String::new(), 0);
        for at in path_starts(path) {
            let from_root = path[at..].strip_prefix(self.crate_name()).and_then(|rest| rest.strip_prefix("::"));
            if let Some(from_root) = from_root.filter(|rest| !self.writes_in_full(first_name(rest))) {
                recorded.push_str(&path[copied..at]);
                copied = path.len() - from_root.len();
            }
        }
        if recorded.is_empty() {
            return Cow::Borrowed(&path[copied..]);
        }
        recorded.push_str(&path[copied..]);
        Cow::Owned(recorded)
    }

    /// The item at `path` from the root of this crate (what source text has after `crate::`), as this shard writes it.
    pub fn from_root<'a>(&self, path: &'a str) -> Cow<'a, str> {
        if !path.is_empty() && self.writes_in_full(first_name(path)) {
            Cow::Owned(format!("{}::{path}", self.crate_name()))
        } else {
            Cow::Borrowed(path)
        }
    }

    /// `path`, written by this shard, as the shards of other crates write it: the items of this crate, those in the types
    /// of `<Stats as Clone>::clone` too, get its name in front.
    pub fn complete<'a>(&self, path: &'a str) -> Cow<'a, str> {
        if path.is_empty() {
            return Cow::Owned(self.crate_name().to_string());
        }
        // The names in the path of a method of another crate are that crate's: `Idx` in `core::ops::Range::<Idx>::new`
        // is the parameter of the impl.
        if path.starts_with(in_name) && path.contains("::<") && !item_path::is_full(path, self.crate_name()) && !self.is_own_from_root(path, 0, false) {
            return Cow::Borrowed(path);
        }
        self.own_in_full(path, false)
    }

    /// `ty`, a type or trait written by this shard, as the shards of other crates write it.
    pub fn complete_type<'a>(&self, ty: &'a str) -> Cow<'a, str> {
        self.own_in_full(ty, true)
    }

    fn own_in_full<'a>(&self, text: &'a str, is_type: bool) -> Cow<'a, str> {
        let (mut complete, mut copied) = (String::new(), 0);
        for at in path_starts(text).filter(|&at| self.is_own_from_root(text, at, is_type)) {
            complete.push_str(&text[copied..at]);
            complete.push_str(self.crate_name());
            complete.push_str("::");
            copied = at;
        }
        if complete.is_empty() {
            return Cow::Borrowed(text);
        }
        complete.push_str(&text[copied..]);
        Cow::Owned(complete)
    }

    /// Whether the path that starts at byte `at` of `text`, a type or the path of an item, leads from the root of this
    /// crate to one of its items.
    fn is_own_from_root(&self, text: &str, at: usize, is_type: bool) -> bool {
        let name = first_name(&text[at..]);
        let after = &text[at + name.len()..];
        // Alone inside a type, a name is that of a type or trait. `str` is not the module `str` of the crate, and in
        // `Iterator<Item = u8>` neither is `Item` the struct of that name.
        let alone_in_type = (is_type || at > 0) && !after.starts_with("::");
        if name == self.crate_name() || alone_in_type && after.starts_with(" =") {
            return false;
        }
        // An import and a local have their bare name for a path too. No path into another crate starts with the `_` of
        // `const _: () = { … }`.
        let is_item = |(_, def): (u32, &DefEntry)| match DefKind::from(def.kind) {
            DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::Trait | DefKind::TraitAlias | DefKind::TyAlias | DefKind::ForeignTy => true,
            DefKind::Mod | DefKind::Fn | DefKind::Const | DefKind::Static | DefKind::Macro => !alone_in_type,
            _ => false,
        };
        name == "_" && !after.is_empty() || self.definitions_at_path(name).any(is_item)
    }
}

fn in_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The first name of a path, `r#type` for `r#type::Kind`.
fn first_name(path: &str) -> &str {
    let raw = if path.starts_with("r#") { "r#".len() } else { 0 };
    &path[..path[raw..].find(|c| !in_name(c)).map_or(path.len(), |end| raw + end)]
}

/// Where the paths of a text start: in `<a::B as c::D<'e, F>>::g` at `a`, `as`, `c` and `F`.
fn path_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    let mut before = ' ';
    text.char_indices().filter_map(move |(at, c)| {
        let starts = in_name(c) && !in_name(before) && !matches!(before, ':' | '#' | '\'' | '{');
        before = c;
        starts.then_some(at)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::cursor_precedence_tests::def;
    use crate::writer::{IndexWriter, RawDefinition};

    /// A shard of the crate `krate` with these items.
    fn shard(krate: &str, items: &[(&str, DefKind)]) -> IndexReader<Vec<u8>> {
        let mut writer = IndexWriter::new(krate, "0.1.0");
        for (line, &(path, kind)) in (1..).zip(items) {
            let name = path.rsplit("::").next().unwrap_or_default();
            writer.add_definition(RawDefinition { path: path.to_string(), ..def(line, kind, name, (line, 1, line, 9)) });
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        writer.write_to(&mut bytes).unwrap();
        IndexReader::from_buffer(bytes.into_inner()).unwrap()
    }

    #[test]
    fn an_item_named_like_a_crate_is_written_in_full() {
        // `config` is a crate that `app` is compiled with; `configs` is no crate.
        let app = shard("app", &[("", DefKind::Mod), ("app::config", DefKind::Mod), ("app::config::load", DefKind::Fn), ("configs", DefKind::Mod), ("load", DefKind::Fn)]);
        for (written, complete, from_root) in [
            ("load", "app::load", "load"),
            ("configs::load", "app::configs::load", "configs::load"),
            ("app::config", "app::config", "config"),
            ("app::config::load", "app::config::load", "config::load"),
        ] {
            assert_eq!((&*app.recorded(written), &*app.recorded(complete)), (written, written));
            assert_eq!((&*app.complete(written), &*app.complete(complete)), (complete, complete));
            assert_eq!(app.from_root(from_root), written);
        }
        // What starts with the name of the crate `config` is not in this one.
        for elsewhere in ["config", "config::load", "app"] {
            assert_eq!((&*app.recorded(elsewhere), &*app.complete(elsewhere)), (elsewhere, elsewhere));
        }
        assert_eq!((&*app.recorded(""), &*app.complete(""), &*app.from_root("")), ("", "app", ""));

        // The tests of the library are compiled with the crate, the library is not.
        let lib = shard("app", &[("", DefKind::Mod), ("config", DefKind::Mod), ("config::load", DefKind::Fn)]);
        assert_eq!((&*lib.recorded("app::config::load"), &*lib.from_root("config::load")), ("config::load", "config::load"));
        assert_eq!(lib.complete("config::load"), "app::config::load");

        // In `config` itself its module is always in full.
        let config = shard("config", &[("", DefKind::Mod), ("config::config", DefKind::Mod), ("config::config::load", DefKind::Fn), ("load", DefKind::Fn)]);
        assert_eq!((&*config.recorded("config::load"), &*config.recorded("config::config::load")), ("load", "config::config::load"));
        assert_eq!((&*config.from_root("config::load"), &*config.from_root("load")), ("config::config::load", "load"));
        assert_eq!((&*config.complete("load"), &*config.complete("config::config::load")), ("config::load", "config::config::load"));
    }

    #[test]
    fn the_standard_library_writes_every_path_in_full() {
        // The module `core::io` is unstable and has no item.
        let core = shard("core", &[("core", DefKind::Mod), ("core::fmt", DefKind::Mod), ("core::io::write::Write", DefKind::Trait)]);
        for path in ["core", "core::fmt::Debug", "core::io::write::Write", "core::io::write::Write::write_all"] {
            assert_eq!((&*core.recorded(path), &*core.complete(path)), (path, path));
        }
        assert_eq!(core.from_root("io::write::Write"), "core::io::write::Write");
        // A local has its bare name for a path: this one makes no such shard of its crate.
        let app = shard("app", &[("", DefKind::Mod), ("app", DefKind::Local), ("load", DefKind::Fn)]);
        assert_eq!(app.recorded("app::load"), "load");
    }

    #[test]
    fn the_own_types_in_a_path_get_the_crate_in_front() {
        let items = [
            ("", DefKind::Mod),
            ("Stats", DefKind::Struct),
            ("Item", DefKind::Struct),
            ("sink", DefKind::Mod),
            ("sink::Sink", DefKind::Trait),
            ("str", DefKind::Mod),
            ("serde", DefKind::Use),
            ("tokio", DefKind::Local),
            ("app::log", DefKind::Mod),
            ("r#type", DefKind::Mod),
        ];
        let app = shard("app", &items);
        for (written, complete) in [
            ("<Stats as core::clone::Clone>::clone", "<app::Stats as core::clone::Clone>::clone"),
            ("<Stats as sink::Sink>::write", "<app::Stats as app::sink::Sink>::write"),
            ("<alloc::vec::Vec<Stats> as sink::Sink>::write", "<alloc::vec::Vec<app::Stats> as app::sink::Sink>::write"),
            ("sink::<impl sink::Sink for &'a mut Stats>::write", "app::sink::<impl app::sink::Sink for &'a mut app::Stats>::write"),
            ("<app::log::Log as log::Log>::log", "<app::log::Log as log::Log>::log"),
            ("<&str as sink::Sink>::write", "<&str as app::sink::Sink>::write"),
            ("<dyn Iterator<Item = u8> as sink::Sink>::write", "<dyn Iterator<Item = u8> as app::sink::Sink>::write"),
            ("Stats<Item>::new", "app::Stats<app::Item>::new"),
            ("<Stats<dyn Fn() -> Item> as sink::Sink>::write", "<app::Stats<dyn Fn() -> app::Item> as app::sink::Sink>::write"),
            ("sink::file::<impl sink::file::Log>::open", "app::sink::file::<impl app::sink::file::Log>::open"),
            ("serde::de::Error", "serde::de::Error"),
            ("core::ops::Range::<Item>::contains", "core::ops::Range::<Item>::contains"),
            ("core::ops::Range<Item>", "core::ops::Range<app::Item>"),
            ("tokio::spawn", "tokio::spawn"),
            ("sink::write::{closure#0}", "app::sink::write::{closure#0}"),
            ("r#type::Kind", "app::r#type::Kind"),
        ] {
            assert_eq!((&*app.complete(written), &*app.recorded(complete)), (complete, written));
        }
        // `str` alone is an item in the path of an item, and the type `str` in a type.
        assert_eq!((&*app.complete("str"), &*app.complete_type("str")), ("app::str", "str"));
        assert_eq!(app.complete_type("&'a mut Stats<str, str::Chars>"), "&'a mut app::Stats<str, app::str::Chars>");
    }
}
