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
use crate::format::{DefKind, ItemVis, UseOwner};
use crate::raw_names;
use crate::reader::IndexReader;
use std::collections::{HashMap, VecDeque};

/// Where the other crates find the items of one crate.
#[derive(Debug, Default)]
pub struct Exports {
    /// The shortest path of a module, or an enum, by its path as the shard writes it.
    modules: HashMap<String, String>,
    /// The shortest path at which a `pub use` has an item under its own name, by the number of the definition. For a glob
    /// the compiler lists the names it brings in, without those hidden by an item of the module.
    items: HashMap<u32, String>,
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
        // `__private` and the like are `pub` for the macros of the crate only.
        let is_for_others = |name: &str, vis: ItemVis| vis == ItemVis::Public && !name.starts_with("__");
        let mut pub_modules = HashMap::<&str, Vec<(u32, &str)>>::new();
        for (number, def) in (0..).zip(defs) {
            let path = reader.get_str(def.path_offset());
            if DefKind::from(def.kind) == DefKind::Mod && is_for_others(name_of(path), def.item_vis()) && !path.is_empty() && path != krate {
                pub_modules.entry(module_of(path, krate)).or_default().push((number, path));
            }
        }
        let mut exports = Self::default();
        let mut next = VecDeque::from([(UseOwner::CrateRoot, "", krate.to_string())]);
        while let Some((owner, module, exported)) = next.pop_front() {
            if exports.modules.contains_key(module) {
                continue;
            }
            for &(number, path) in pub_modules.get(module).into_iter().flatten() {
                next.push_back((UseOwner::Def(number), path, format!("{exported}::{}", name_of(path))));
            }
            for import in reader.uses_for_owner(owner).filter(|import| is_for_others(import.name, import.vis) && !import.is_glob() && !import.is_underscore()) {
                let name = raw_names::of_bare(import.name);
                for (space, target) in [(Namespace::Types, import.type_def), (Namespace::Values, import.value_def), (Namespace::Macros, import.macro_def)] {
                    let Some(number) = target.and_then(|target| reader.ty_arena().def(target)?.local_def_idx) else { continue };
                    let Some(def) = defs.get(number as usize) else { continue };
                    let (path, kind) = (reader.get_str(def.path_offset()), DefKind::from(def.kind));
                    // The constructor of a struct has a name where the struct itself is hidden.
                    if Namespace::of(kind) != space {
                        continue;
                    }
                    let at = format!("{exported}::{name}");
                    if matches!(kind, DefKind::Mod | DefKind::Enum) {
                        next.push_back((UseOwner::Def(number), path, at.clone()));
                    }
                    if name == name_of(path) {
                        exports.items.entry(number).or_insert(at);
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
        let (number, _) = reader.definitions_at_path(path).find(|(_, def)| DefKind::from(def.kind) == kind && def.item_vis() == ItemVis::Public)?;
        // `#[macro_export]` puts a macro at the root, whatever module it is written in.
        if kind == DefKind::Macro {
            return Some(format!("{krate}::{}", name_of(path)));
        }
        let declared = self.modules.get(module_of(path, krate)).map(|module| format!("{module}::{}", name_of(path)));
        [declared, self.items.get(&number).cloned()].into_iter().flatten().min_by_key(|at| at.matches("::").count())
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
    use DefKind::{Enum, Fn, Mod, Struct};
    use ItemVis::{Private, Public};

    /// `owner` is the path of a module, `target` that of an item; a `use` of the name `*` is a glob. The names it brings in
    /// follow it, as the compiler lists them.
    struct Import(&'static str, &'static str, &'static str);

    fn shard(krate: &str, items: &[(&str, DefKind, ItemVis)], imports: &[Import]) -> IndexReader<Vec<u8>> {
        let mut writer = IndexWriter::new(krate, "0.1.0");
        for (line, &(path, kind, vis)) in (1..).zip(items) {
            writer.add_definition(RawDefinition { path: path.to_string(), visibility: vis as u8, ..def(line, kind, name_of(path), (line, 1, line, 9)) });
        }
        let number = |path: &str| items.iter().position(|item| item.0 == path).unwrap() as u32;
        for Import(owner, name, target) in imports {
            let kind = items[number(target) as usize].1;
            let target = writer.intern_ty_def(RawTyDef::Local { path: target, local_def_idx: number(target) });
            writer.add_use(RawUse {
                owner: if owner.is_empty() { UseOwner::CrateRoot } else { UseOwner::Def(number(owner)) },
                def_index: None,
                name,
                type_def: (kind != Fn).then_some(target),
                // A unit struct has a constructor of its name.
                value_def: matches!(kind, Fn | Struct).then_some(target),
                macro_def: None,
                vis: Public,
                flags: if *name == "*" { USE_FLAG_REEXPORT | USE_FLAG_GLOB } else { USE_FLAG_REEXPORT },
                prim_ty: UsePrimTy::None,
            });
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        writer.write_to(&mut bytes).unwrap();
        IndexReader::from_buffer(bytes.into_inner()).unwrap()
    }

    fn assert_paths(krate: &IndexReader<Vec<u8>>, expected: &[(&str, DefKind, Option<&str>)]) {
        let exports = Exports::of(krate);
        for &(item, kind, exported) in expected {
            assert_eq!(exports.path_of(krate, item, kind).as_deref(), exported, "{item}");
        }
    }

    #[test]
    fn an_item_is_found_through_the_globs_and_modules_that_export_it() {
        // The layout of `regex`: a private module of the crate's name holds everything, and only globs export it.
        let items = [
            ("", Mod, Public),
            ("bytes", Mod, Public),
            ("regex::regex", Mod, Private),
            ("regex::regex::bytes", Mod, Public),
            ("regex::regex::bytes::Regex", Struct, Public),
            ("regex::regex::string", Mod, Public),
            ("regex::regex::string::Regex", Struct, Public),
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
            Import("__private", "Unseen", "hidden::Unseen"),
            Import("", "__rt", "hidden"),
            Import("bytes", "*", "regex::regex::bytes"),
            Import("bytes", "Regex", "regex::regex::bytes::Regex"),
            Import("", "*", "regex::regex::string"),
            Import("", "Regex", "regex::regex::string::Regex"),
            Import("", "Named", "hidden::Named"),
            Import("bytes", "Named", "hidden::Named"),
            Import("", "Other", "hidden::Renamed"),
            Import("", "outer", "inner"),
        ];
        let expected = [
            ("regex::regex::bytes::Regex", Struct, Some("regex::bytes::Regex")),
            ("regex::regex::string::Regex", Struct, Some("regex::Regex")),
            ("hidden::Named", Struct, Some("regex::Named")),
            ("hidden::Renamed", Struct, None),
            ("hidden::Unseen", Struct, None),
            ("inner::deep::Item", Struct, Some("regex::outer::deep::Item")),
            ("inner::deep::Private", Struct, None),
            ("inner::exported", DefKind::Macro, Some("regex::exported")),
            ("hidden", Mod, None),
            ("__private::ForMacros", Struct, None),
        ];
        assert_paths(&shard("regex", &items, &imports), &expected);
    }

    /// `Row` and `deep` of `api` had the path of the root, which has others of these names.
    #[test]
    fn an_item_that_the_module_of_a_glob_hides_has_its_longer_path() {
        let items = [
            ("", Mod, Public),
            ("api", Mod, Public),
            ("api::Row", Struct, Public),
            ("api::Both", Struct, Public),
            ("api::Shown", Struct, Public),
            ("api::deep", Mod, Public),
            ("api::deep::Item", Struct, Public),
            ("api::Kind", Enum, Public),
            ("Row", Struct, Public),
            ("Both", Fn, Public),
            ("deep", Mod, Public),
            ("prelude", Mod, Public),
        ];
        let imports =
            [Import("", "*", "api"), Import("", "Both", "api::Both"), Import("", "Shown", "api::Shown"), Import("", "Kind", "api::Kind"), Import("prelude", "Row", "api::Row")];
        let expected = [
            ("api::Row", Struct, Some("app::api::Row")),
            ("Row", Struct, Some("app::Row")),
            ("api::Both", Struct, Some("app::Both")),
            ("Both", Fn, Some("app::Both")),
            ("api::Shown", Struct, Some("app::Shown")),
            ("api::deep::Item", Struct, Some("app::api::deep::Item")),
            ("api::deep", Mod, Some("app::api::deep")),
            ("api::Kind", Enum, Some("app::Kind")),
        ];
        assert_paths(&shard("app", &items, &imports), &expected);
    }

    /// The compiler lists an import by its bare name: `pub use hidden::r#type;` brings in `type`.
    #[test]
    fn an_item_with_a_raw_name_is_exported_under_it() {
        let items = [
            ("", Mod, Public),
            ("hidden", Mod, Private),
            ("hidden::r#type", Fn, Public),
            ("hidden::gen", Fn, Public),
            ("hidden::r#match", Mod, Public),
            ("hidden::r#match::Arm", Struct, Public),
        ];
        let imports = [Import("", "type", "hidden::r#type"), Import("", "gen", "hidden::gen"), Import("", "match", "hidden::r#match")];
        let expected = [("hidden::r#type", Fn, Some("app::r#type")), ("hidden::gen", Fn, Some("app::gen")), ("hidden::r#match::Arm", Struct, Some("app::r#match::Arm"))];
        assert_paths(&shard("app", &items, &imports), &expected);
    }

    #[test]
    fn a_private_module_does_not_go_by_the_path_of_the_function_of_its_name() {
        let items = [("", Mod, Public), ("tokens", Mod, Private), ("tokens", Fn, Public)];
        assert_paths(&shard("app", &items, &[]), &[("tokens", Fn, Some("app::tokens")), ("tokens", Mod, None)]);
    }
}
