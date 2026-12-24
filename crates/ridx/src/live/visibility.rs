/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whether a name can be used in a module of the crate that is asked about.

use ridx_format::{item_path, ItemVis};
use ridx_syntax::name_res::per_ns::is_descendant_or_eq;
use ridx_syntax::name_res::{CrateDefMap, CrateId, GlobalDefId, ModuleId, ModuleTree, VisKind};

use super::v5_db::RidxV5ItemDb;

/// Whether the item or member `raw_def` can be used in the module `cur_mod` of the crate `cur_krate`.
pub(super) fn is_def_visible_from(db: &RidxV5ItemDb<'_>, cur_krate: CrateId, cur_mod: ModuleId, dm: &CrateDefMap, raw_def: GlobalDefId) -> bool {
    // The members of an `impl` that was edited have the visibility of now.
    if let Some(member) = dm.local_impls.assoc_items.iter().find(|member| member.def == raw_def) {
        return matches!(member.vis, VisKind::Public | VisKind::Crate) || is_descendant_or_eq(&dm.mod_tree, cur_mod, member.vis_mod);
    }
    if raw_def.krate == CrateId::LOCAL_OVERLAY {
        return true;
    }
    let def = db.canonical_def(raw_def);
    let Some(reader) = db.ws.readers().get(def.krate.0 as usize) else { return false };
    reader.definitions().get(def.index as usize).is_none_or(|d| is_visible_from(db, cur_krate, cur_mod, dm, def, ItemVis::from_u8(d.visibility)))
}

/// Whether what has the visibility `vis` and is declared as `def`, or in the type `def`, can be used in the module `cur_mod`
/// of the crate `cur_krate`.
pub(super) fn is_visible_from(db: &RidxV5ItemDb<'_>, cur_krate: CrateId, cur_mod: ModuleId, dm: &CrateDefMap, def: GlobalDefId, vis: ItemVis) -> bool {
    match vis {
        ItemVis::Public => return true,
        _ if def.krate != cur_krate => return false,
        ItemVis::Crate => return true,
        ItemVis::Restricted | ItemVis::Private => {}
    }
    let krate = def.krate.0 as usize;
    let Some((reader, d)) = db.ws.readers().get(krate).and_then(|reader| Some((reader, reader.definitions().get(def.index as usize)?))) else { return true };
    let declared = module_of(&dm.mod_tree, item_path::to_root(reader.get_str(d.path_offset()), &db.metas[krate].crate_name));
    // The index does not tell `pub(super)` from a `pub(in path)` that reaches further.
    let within = if vis == ItemVis::Restricted { dm.mod_tree.module(declared).parent } else { declared };
    is_descendant_or_eq(&dm.mod_tree, cur_mod, within)
}

/// The module that declares the item or member with the index path `path`. After the modules the path may have a function,
/// an `impl` (`<impl crate::Type>`), a type and its arguments.
fn module_of(tree: &ModuleTree, path: &str) -> ModuleId {
    let mut module = ModuleId::ROOT;
    let Some((around, _)) = path.rsplit_once("::") else { return module };
    for name in around.split("::") {
        let Some(inner) = tree.find_child(module, name) else { break };
        module = inner;
    }
    module
}

#[cfg(test)]
mod tests {
    use ridx_syntax::name_res::{CrateId, MemItemDb, MemSourceDb, ModuleTree};

    use super::module_of;

    #[test]
    fn the_module_of_an_item_or_member_is_read_from_its_path() {
        let mut sources = MemSourceDb::new();
        let root = sources.add_file("src/lib.rs", "pub mod ast { pub mod parse {} pub mod r#type {} } mod other {}");
        let tree = ModuleTree::build(&MemItemDb::new(), &sources, CrateId(0), root);
        for (path, module) in [
            ("ast::parse::ParserI::<'s, P>::parse_group", "crate::ast::parse"),
            ("ast::parse::Parser", "crate::ast::parse"),
            ("ast::Wrap::<fn(ast::parse::A) -> B, C<D>>::call", "crate::ast"),
            ("ast::type::Node::new", "crate::ast::type"),
            ("ast::parse", "crate::ast"),
            // An `impl` in another module than its type, and a type in a function.
            ("other::<impl ast::parse::Parser>::helper", "crate::other"),
            ("ast::parse::run::Local::field", "crate::ast::parse"),
            ("Top::<T>::get", "crate"),
            ("lonely", "crate"),
        ] {
            assert_eq!(tree.crate_path(module_of(&tree, path)), module, "{path}");
        }
    }
}
