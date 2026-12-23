/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The paths by which other crates name the items of a crate, from its `pub` modules and the `pub use`s the compiler
//! resolved: `regex::bytes::Regex` for the item at `regex::regex::bytes::Regex`, which a glob in the module `bytes` exports.

use super::root_items::Namespace;
use super::WorkspaceIndex;
use crate::format::{DefEntry, DefKind, ItemVis, UseOwner};
use crate::item_path;
use crate::reader::IndexReader;
use std::collections::{HashMap, VecDeque};

/// Where the other crates find the items of one crate. The keys are paths as its shard writes them.
#[derive(Debug, Default)]
pub struct Exports {
    /// The shortest path that a module, or an enum, has the items it declares at: its own, or that of a module with a
    /// glob of it.
    modules: HashMap<String, String>,
    /// The shortest path of an item that a `pub use` names, under its own name.
    items: HashMap<String, String>,
}

impl WorkspaceIndex {
    /// The exports of the crate of reader `idx`; `None` when it is no library (a binary, a test), which no crate can name.
    pub fn exports(&self, idx: usize) -> Option<Exports> {
        let is_library = self.target_kind_at(idx).is_none_or(|kind| kind.is_lib());
        self.readers.get(idx).filter(|_| is_library).map(Exports::of)
    }
}

impl Exports {
    fn of<B: AsRef<[u8]>>(reader: &IndexReader<B>) -> Self {
        let krate = reader.crate_name();
        let defs = reader.definitions();
        let mut pub_modules = HashMap::<&str, Vec<(u32, &str)>>::new();
        for (number, def) in (0..).zip(defs) {
            let path = reader.get_str(def.path_offset());
            // `__private` and the like are `pub` for the macros of the crate only.
            let is_named_by_others = def.item_vis() == ItemVis::Public && !name_of(path).starts_with("__");
            if DefKind::from(def.kind) == DefKind::Mod && is_named_by_others && !path.is_empty() && path != krate {
                pub_modules.entry(module_of(path, krate)).or_default().push((number, path));
            }
        }
        let mut exports = Self::default();
        // A module that a glob exports has its items at the path of the glob's module, so it goes before the longer ones.
        let mut next = VecDeque::from([(UseOwner::CrateRoot, "", krate.to_string())]);
        while let Some((owner, module, exported)) = next.pop_front() {
            if exports.modules.contains_key(module) {
                continue;
            }
            for &(number, path) in pub_modules.get(module).into_iter().flatten() {
                next.push_back((UseOwner::Def(number), path, format!("{exported}::{}", name_of(path))));
            }
            for import in reader.uses_for_owner(owner).filter(|import| import.vis == ItemVis::Public && !import.is_underscore() && !import.name.starts_with("__")) {
                for target in [import.type_def, import.value_def, import.macro_def].into_iter().flatten() {
                    let Some(number) = reader.ty_arena().def(target).and_then(|target| target.local_def_idx) else { continue };
                    let Some(def) = defs.get(number as usize) else { continue };
                    let path = reader.get_str(def.path_offset());
                    let holds_items = matches!(DefKind::from(def.kind), DefKind::Mod | DefKind::Enum);
                    if import.is_glob() {
                        next.push_front((UseOwner::Def(number), path, exported.clone()));
                        continue;
                    }
                    let at = format!("{exported}::{}", import.name);
                    if holds_items {
                        next.push_back((UseOwner::Def(number), path, at.clone()));
                    }
                    if import.name == name_of(path) {
                        exports.items.entry(path.to_string()).or_insert(at);
                    }
                }
            }
            exports.modules.insert(module.to_string(), exported);
        }
        exports
    }

    /// The shortest path of the item of the kind `kind` at `path`, as `reader`, the shard of its crate, writes it. `None`
    /// when the item is not `pub`, or no module exports it.
    pub fn path_of<B: AsRef<[u8]>>(&self, reader: &IndexReader<B>, path: &str, kind: DefKind) -> Option<String> {
        let krate = reader.crate_name();
        reader.definitions_at_path(path).find(|(_, def)| DefKind::from(def.kind) == kind && def.item_vis() == ItemVis::Public)?;
        // `#[macro_export]` puts a macro at the root, whatever module it is written in.
        if kind == DefKind::Macro {
            return Some(format!("{krate}::{}", name_of(path)));
        }
        let declared = self.modules.get(module_of(path, krate)).map(|module| format!("{module}::{}", name_of(path)));
        // What a module with a glob names itself hides the item of that name the glob brings in, when both are types or both
        // are values. A struct can be both.
        let space = Namespace::of(kind);
        let hides = |(number, def): (u32, &DefEntry)| match DefKind::from(def.kind) {
            DefKind::Use => reader.uses_iter().any(|import| import.def_index == Some(number) && space.is_in(&import)),
            DefKind::Struct if space == Namespace::Values => true,
            declared => Namespace::of(declared) == space,
        };
        let declared = declared.filter(|at| {
            let there = reader.from_root(item_path::to_root(at, krate));
            there == path || !reader.definitions_at_path(&there).any(hides)
        });
        [self.items.get(path).cloned(), declared].into_iter().flatten().min_by_key(|at| at.matches("::").count())
    }
}

fn name_of(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

/// The module that an item of the crate `krate` is declared in, `""` for the root.
fn module_of<'a>(path: &'a str, krate: &str) -> &'a str {
    path.rsplit_once("::").map(|(module, _)| module).filter(|module| *module != krate).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::cursor_precedence_tests::def;
    use crate::writer::{IndexWriter, RawDefinition};
    use crate::{RawTyDef, RawUse, UsePrimTy, USE_FLAG_GLOB, USE_FLAG_REEXPORT};

    /// `owner` is the path of a module, `target` that of an item; a `use` of the name `*` is a glob.
    struct Import(&'static str, &'static str, &'static str);

    fn shard(krate: &str, items: &[(&str, DefKind, ItemVis)], imports: &[Import]) -> IndexReader<Vec<u8>> {
        let mut writer = IndexWriter::new(krate, "0.1.0");
        for (line, &(path, kind, vis)) in (1..).zip(items) {
            writer.add_definition(RawDefinition { path: path.to_string(), visibility: vis as u8, ..def(line, kind, name_of(path), (line, 1, line, 9)) });
        }
        let number = |path: &str| items.iter().position(|item| item.0 == path).unwrap() as u32;
        for Import(owner, name, target) in imports {
            let is_value = Namespace::of(items[number(target) as usize].1) == Namespace::Values;
            let target = writer.intern_ty_def(RawTyDef::Local { path: target, local_def_idx: number(target) });
            writer.add_use(RawUse {
                owner: if owner.is_empty() { UseOwner::CrateRoot } else { UseOwner::Def(number(owner)) },
                def_index: items.iter().position(|item| item.0 == *name && item.1 == DefKind::Use).map(|number| number as u32),
                name,
                type_def: (!is_value).then_some(target),
                value_def: is_value.then_some(target),
                macro_def: None,
                vis: ItemVis::Public,
                flags: if *name == "*" { USE_FLAG_REEXPORT | USE_FLAG_GLOB } else { USE_FLAG_REEXPORT },
                prim_ty: UsePrimTy::None,
            });
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        writer.write_to(&mut bytes).unwrap();
        IndexReader::from_buffer(bytes.into_inner()).unwrap()
    }

    #[test]
    fn an_item_is_found_through_the_globs_and_modules_that_export_it() {
        use DefKind::{Mod, Struct};
        use ItemVis::{Private, Public};
        // The layout of `regex`: a private module of the crate's name holds everything, and only globs export it.
        let items = [
            ("", Mod, Public),
            ("bytes", Mod, Public),
            ("regex::regex", Mod, Private),
            ("regex::regex::bytes", Mod, Public),
            ("regex::regex::bytes::Regex", Struct, Public),
            ("regex::regex::string", Mod, Public),
            ("regex::regex::string::Regex", Struct, Public),
            ("regex::regex::string::Error", Struct, Public),
            ("Error", Struct, Public),
            ("hidden", Mod, Private),
            ("hidden::Named", Struct, Public),
            ("hidden::Renamed", Struct, Public),
            ("hidden::Unseen", Struct, Public),
            ("inner", Mod, Private),
            ("inner::deep", Mod, Public),
            ("inner::deep::Item", Struct, Public),
            ("inner::deep::Private", Struct, Private),
            ("inner::exported", DefKind::Macro, Public),
            ("__private", Mod, Public),
            ("__private::ForMacros", Struct, Public),
        ];
        let imports = [
            Import("__private", "*", "hidden"),
            Import("", "__rt", "hidden"),
            Import("bytes", "*", "regex::regex::bytes"),
            Import("", "*", "regex::regex::string"),
            Import("", "Named", "hidden::Named"),
            Import("bytes", "Named", "hidden::Named"),
            Import("", "Other", "hidden::Renamed"),
            Import("", "outer", "inner"),
        ];
        let regex = shard("regex", &items, &imports);
        let exports = Exports::of(&regex);
        for (item, kind, exported) in [
            ("regex::regex::bytes::Regex", Struct, Some("regex::bytes::Regex")),
            ("regex::regex::string::Regex", Struct, Some("regex::Regex")),
            ("regex::regex::string::Error", Struct, None),
            ("Error", Struct, Some("regex::Error")),
            ("hidden::Named", Struct, Some("regex::Named")),
            ("hidden::Renamed", Struct, None),
            ("hidden::Unseen", Struct, None),
            ("inner::deep::Item", Struct, Some("regex::outer::deep::Item")),
            ("inner::deep::Private", Struct, None),
            ("inner::exported", DefKind::Macro, Some("regex::exported")),
            ("hidden", Mod, None),
            ("__private::ForMacros", Struct, None),
        ] {
            assert_eq!(exports.path_of(&regex, item, kind).as_deref(), exported, "{item}");
        }
    }

    #[test]
    fn a_name_of_the_module_hides_only_what_can_have_that_name_no_more() {
        use DefKind::{Fn, Mod, Struct, Use};
        use ItemVis::{Private, Public};
        let items = [
            ("", Mod, Public),
            ("api", Mod, Private),
            ("api::Both", Struct, Public),
            ("Both", Fn, Public),
            ("api::parse", Fn, Public),
            ("parse", Mod, Public),
            ("api::Row", Fn, Public),
            ("Row", Struct, Public),
            ("other", Mod, Private),
            ("other::Item", Struct, Public),
            ("api::Item", Struct, Public),
            ("api::item", Fn, Public),
            ("Item", Use, Private),
            ("item", Use, Private),
        ];
        let krate = shard("app", &items, &[Import("", "*", "api"), Import("", "Item", "other::Item"), Import("", "item", "other::Item")]);
        let exports = Exports::of(&krate);
        for (item, kind, exported) in [
            ("api::Both", Struct, Some("app::Both")),
            ("Both", Fn, Some("app::Both")),
            ("api::parse", Fn, Some("app::parse")),
            ("api::Row", Fn, None),
            // A `use` hides what the glob has too, but a type hides no function.
            ("api::Item", Struct, None),
            ("api::item", Fn, Some("app::item")),
        ] {
            assert_eq!(exports.path_of(&krate, item, kind).as_deref(), exported, "{item}");
        }
    }

    #[test]
    fn a_private_module_does_not_go_by_the_path_of_the_function_of_its_name() {
        let items = [("", DefKind::Mod, ItemVis::Public), ("tokens", DefKind::Mod, ItemVis::Private), ("tokens", DefKind::Fn, ItemVis::Public)];
        let krate = shard("app", &items, &[]);
        let exports = Exports::of(&krate);
        assert_eq!(exports.path_of(&krate, "tokens", DefKind::Fn).as_deref(), Some("app::tokens"));
        assert_eq!(exports.path_of(&krate, "tokens", DefKind::Mod), None);
    }
}
