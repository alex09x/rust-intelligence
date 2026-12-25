/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What the text of a file declares, for the types of code in the other files of its crate. The questions are those of
//! [`TyDefDb`], which the index answers for the items that it knows as they are.

use super::autoderef::{impl_target_key_of_ty, NormOwner};
use super::db::{CtorShapeKind, MethodCand, TraitAssocFnMeta, TyDefDb, TyLangItem, WhereObligation};
use super::local_defs::{count_cst_generics, LocalCstDefs};
use super::local_defs_impl::{find_assoc_fn, probe_impl_self_compat};
use super::lower_ty::effective_target_def;
use super::trait_solve::{collect_cst_fn_obligations, collect_cst_impl_obligations, SolveEnv};
use super::ty::InferTyId;
use super::uf_table::UnionFindTable;
use super::{InferTyArena, InferenceTable};
use crate::name_res::{CrateDefMap, CrateId, CrateSnapshot, FileId, FileNameRes, GlobalDefId, ImplTargetKey, ItemDb, ItemKind, ModuleTree};
use crate::sema_fn::norm_ident;
use crate::{NodeId, SyntaxKind as K, SyntaxTree};

/// The items of a text that the index does not know as they are in it, and the names in them.
pub struct Declarations {
    names: FileNameRes,
    defs: LocalCstDefs,
    /// Which of the files with other items than the index it is.
    file: usize,
}

impl Declarations {
    /// Reads `tree`, the text that `map` has the items of `file` from. A file of no module, one that `cfg` leaves out, declares nothing.
    pub fn read(tree: &SyntaxTree<'_>, snapshot: &CrateSnapshot, new_mod_tree: Option<&ModuleTree>, map: &CrateDefMap, db: &dyn ItemDb, file: FileId) -> Self {
        let (mut names, mut defs) = (FileNameRes::new(), LocalCstDefs::new());
        if new_mod_tree.unwrap_or(&snapshot.mod_tree).modules_for_file(file).next().is_some() {
            snapshot.resolve_declarations_into(db, new_mod_tree, map, file, tree, &mut names);
            defs.index_declarations(tree, map, db, file);
        }
        Self { names, defs, file: map.dirty_files.iter().position(|&changed| changed == file).unwrap_or(usize::MAX) }
    }

    /// The items themselves. Their nodes are those of the tree that was read.
    pub fn defs(&self) -> &LocalCstDefs {
        &self.defs
    }

    /// The item that has the number `def`, when it is one of these.
    pub fn node_of(&self, def: GlobalDefId) -> Option<NodeId> {
        let item = self.defs.find_item_by_def(def).map(|item| item.node);
        item.or_else(|| self.defs.traits.iter().find(|item| item.def == def).map(|item| item.node))
    }

    pub fn has(&self, def: GlobalDefId) -> bool {
        self.node_of(def).is_some() || self.defs.variants.iter().any(|variant| variant.def == def)
    }

    /// The name of the item `def` in `tree`, which was read.
    pub fn name_of<'t>(&self, tree: &'t SyntaxTree<'_>, def: GlobalDefId) -> Option<&'t str> {
        Some(norm_ident(tree.text(tree.child(self.node_of(def)?, K::Name)?)))
    }

    /// Asks them about types: `tree` is the text that was read, and `db` knows the other items.
    pub fn with<'a>(&'a self, tree: &'a SyntaxTree<'a>, db: &'a dyn TyDefDb) -> TextItems<'a> {
        TextItems { tree, names: &self.names, defs: &self.defs, db, file: self.file }
    }
}

/// The items of a text that is not the one being read, with the database for all others.
#[derive(Clone, Copy)]
pub struct TextItems<'a> {
    tree: &'a SyntaxTree<'a>,
    names: &'a FileNameRes,
    defs: &'a LocalCstDefs,
    db: &'a dyn TyDefDb,
    file: usize,
}

/// `arena` and `vars` as one table while `ask` is answered.
fn in_table<R>(arena: &mut InferTyArena, vars: &mut UnionFindTable, ask: impl FnOnce(&mut InferenceTable) -> R) -> R {
    let mut table = InferenceTable { arena: std::mem::replace(arena, InferTyArena::hollow()), vars: std::mem::take(vars), gid_scratch: Vec::new(), nested_impls: 0 };
    let answer = ask(&mut table);
    (*arena, *vars) = (table.arena, table.vars);
    answer
}

fn in_arena<R>(arena: &mut InferTyArena, ask: impl FnOnce(&mut InferenceTable) -> R) -> R {
    in_table(arena, &mut UnionFindTable::default(), ask)
}

impl TextItems<'_> {
    pub fn fn_sig(&self, def: GlobalDefId, arena: &mut InferTyArena, inputs: &mut Vec<InferTyId>) -> Option<(u16, InferTyId)> {
        in_arena(arena, |table| self.defs.fn_sig(def, self.tree, self.names, self.db, table, inputs))
    }

    pub fn def_ty(&self, def: GlobalDefId, arena: &mut InferTyArena) -> Option<(u16, CtorShapeKind, InferTyId)> {
        in_arena(arena, |table| self.defs.def_ty(def, self.tree, self.names, self.db, table))
    }

    pub fn ctor_tuple_fields(&self, def: GlobalDefId, arena: &mut InferTyArena, fields: &mut Vec<InferTyId>) -> Option<u16> {
        in_arena(arena, |table| self.defs.ctor_tuple_fields(def, self.tree, self.names, self.db, table, fields))
    }

    pub fn field_ty_and_def(&self, owner: GlobalDefId, name: &str, arena: &mut InferTyArena) -> Option<(u16, InferTyId, GlobalDefId)> {
        let (generics, ty, field) = in_arena(arena, |table| self.defs.field_ty_and_def(owner, name, self.tree, self.names, self.db, table))?;
        // The number is the byte where it starts, in this text.
        Some((generics, ty, GlobalDefId::in_another_text(self.file, field.index & 0x0FFF_FFFF)))
    }

    pub fn param_fn_bound(&self, owner: GlobalDefId, param: u16, arena: &mut InferTyArena, inputs: &mut Vec<InferTyId>) -> Option<(TyLangItem, InferTyId)> {
        in_arena(arena, |table| self.defs.param_fn_bound(owner, param, self.tree, self.names, self.db, table, inputs))
    }

    pub fn generic_param_default_ty(&self, def: GlobalDefId, param: u16, arena: &mut InferTyArena) -> Option<InferTyId> {
        in_arena(arena, |table| {
            let of_type = self.defs.generic_param_default_ty(def, param, self.tree, self.names, self.db, table, 0);
            of_type.or_else(|| self.defs.default_in_trait(def, param, self.tree, self.names, self.db, table, 0))
        })
    }

    pub fn owner_where_obligations(&self, owner: GlobalDefId, arena: &mut InferTyArena, out: &mut Vec<WhereObligation>) {
        if let Some(item) = self.defs.find_item_by_def(owner) {
            in_arena(arena, |table| collect_cst_fn_obligations(self.defs, item.node, self.tree, self.names, self.db, table, out));
        }
    }

    pub fn trait_supertraits(&self, of: GlobalDefId, out: &mut Vec<GlobalDefId>) {
        self.defs.collect_supertraits_into(of, self.tree, self.names, self.db, out);
    }

    pub fn trait_of_assoc_fn(&self, def: GlobalDefId) -> Option<TraitAssocFnMeta> {
        self.defs.trait_of_assoc_fn(def, self.tree, self.names, self.db)
    }

    /// The function `name` of the trait `of`, or of one above it.
    pub fn trait_assoc_fn_by_name(&self, of: GlobalDefId, name: &str) -> Option<TraitAssocFnMeta> {
        self.defs.traits.iter().find(|item| item.def == of)?;
        if let Some(own) = self.own_fn_of_trait(of, name) {
            return Some(own);
        }
        // Two traits of an unfinished text can be above each other.
        let (mut above, mut at) = (vec![of], 0);
        while let Some(&next) = above.get(at) {
            let mut more = Vec::new();
            self.trait_supertraits(next, &mut more);
            more.retain(|of| !above.contains(of));
            above.append(&mut more);
            at += 1;
        }
        let own = |&of: &GlobalDefId| if self.defs.traits.iter().any(|item| item.def == of) { self.own_fn_of_trait(of, name) } else { self.db.trait_assoc_fn_by_name(of, name) };
        above.iter().skip(1).find_map(own)
    }

    /// The function `name` that the trait `of` of the text declares itself.
    fn own_fn_of_trait(&self, of: GlobalDefId, name: &str) -> Option<TraitAssocFnMeta> {
        let declared = self.defs.traits.iter().find(|item| item.def == of)?;
        let node = find_assoc_fn(self.tree, declared.node, name, false)?;
        let (trait_fn_def, method_generics) = (self.defs.fn_def_for_node(node), count_cst_generics(self.tree, node));
        Some(TraitAssocFnMeta { trait_def: of, trait_fn_def, trait_generics: declared.trait_generics, method_generics })
    }

    /// The trait that the associated type `def` belongs to.
    pub fn assoc_ty_parent_trait(&self, def: GlobalDefId) -> Option<GlobalDefId> {
        let owner = self.defs.find_item_by_def(def).filter(|item| item.kind == ItemKind::TypeAlias)?.impl_node?;
        self.defs.traits.iter().find(|item| item.node == owner).map(|item| item.def)
    }

    pub fn assoc_ty_trait_bounds(&self, def: GlobalDefId, out: &mut Vec<GlobalDefId>) {
        self.defs.assoc_ty_cst_bounds(def, self.tree, self.names, out);
    }
}

/// The methods and the `impl`s.
impl TextItems<'_> {
    /// Numbers what was found after the first `known` for one who has another tree. A method that `cfg` leaves out has no number of its own.
    fn number(&self, known: usize, found: &mut Vec<MethodCand>) {
        let mut at = 0;
        found.retain_mut(|cand| {
            at += 1;
            if at <= known {
                return true;
            }
            if cand.impl_owner.krate == CrateId::LOCAL_OVERLAY {
                cand.impl_owner = GlobalDefId::in_another_text(self.file, cand.impl_owner.index);
            }
            cand.cst_fn_node = u32::MAX;
            !cand.method_def.is_in_body()
        });
    }

    pub fn inherent_method_cands(&self, target: ImplTargetKey, name: &str, arena: &mut InferTyArena, out: &mut Vec<MethodCand>) {
        let known = out.len();
        in_arena(arena, |table| self.defs.inherent_method_cands(target, name, self.tree, self.names, self.db, table, out));
        self.number(known, out);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn trait_impl_method_cands(
        &self,
        target: ImplTargetKey,
        of: GlobalDefId,
        name: &str,
        step: InferTyId,
        arena: &mut InferTyArena,
        vars: &mut UnionFindTable,
        out: &mut Vec<MethodCand>,
    ) {
        let mut found = Vec::new();
        in_table(arena, vars, |table| self.defs.trait_impl_method_cands(target, of, name, step, self.tree, self.names, self.db, table, &mut found));
        self.number(0, &mut found);
        // An `impl` for all types is found once for each step.
        found.retain(|cand| !out.iter().any(|known| known.method_def == cand.method_def && known.impl_owner == cand.impl_owner));
        out.append(&mut found);
    }

    pub fn trait_decl_method_cand(&self, of: GlobalDefId, args: &[InferTyId], self_ty: InferTyId, name: &str, arena: &mut InferTyArena) -> Option<MethodCand> {
        let found = in_arena(arena, |table| self.defs.trait_decl_method_cand(of, args, self_ty, name, self.tree, self.names, self.db, table))?;
        Some(MethodCand { cst_fn_node: u32::MAX, ..found })
    }

    /// The method `name` of the trait `of`, when the text has both. Its arguments of the trait are not known.
    pub fn method_of_trait(&self, of: GlobalDefId, name: &str, arena: &mut InferTyArena) -> Option<MethodCand> {
        in_arena(arena, |table| self.defs.trait_decl_method_cand_direct(of, &[], InferTyId::UNKNOWN, name, self.tree, table))
    }

    /// Whether the bounds of the `impl` with the node `owner` hold for `subst`.
    pub fn bounds_hold(&self, owner: u32, subst: &[InferTyId], arena: &mut InferTyArena, vars: &mut UnionFindTable) -> bool {
        let Some(owner) = self.defs.impls.iter().find(|item| item.node.0 == owner) else { return true };
        let holds = |table: &mut InferenceTable| super::trait_solve::check_cst_impl_bounds_senv(self.env(), owner.node, owner.impl_generics, subst, table, true, 0);
        in_table(arena, vars, holds)
    }

    /// What the `impl` with the node `owner` asks of its parameters.
    pub fn impl_trait_bounds(&self, owner: u32, arena: &mut InferTyArena, out: &mut Vec<WhereObligation>) {
        in_arena(arena, |table| collect_cst_impl_obligations(self.defs, NodeId(owner), self.tree, self.names, self.db, table, out));
    }

    /// Whether `self_ty` has the trait `of` by an `impl` of the text.
    pub fn solves(&self, of: GlobalDefId, self_ty: InferTyId, args: &[InferTyId], arena: &mut InferTyArena, vars: &mut UnionFindTable) -> bool {
        !self.defs.impls.is_empty() && in_table(arena, vars, |table| super::trait_solve::try_solve_local_cst_impls(self.env(), of, self_ty, args, table, 1))
    }

    /// Whether the `impl` that starts at byte `start` is one for `ty`: of `Of<bool>` there can be others than of `Of<u8>`. Its bounds are not asked.
    pub fn is_impl_for(&self, start: u32, ty: InferTyId, arena: &mut InferTyArena, vars: &mut UnionFindTable) -> bool {
        let Some(known) = self.defs.impls.iter().find(|item| self.tree.range(item.node).start == start as usize) else { return true };
        in_table(arena, vars, |table| {
            let (count, own) = self.defs.lower_impl_self_ty(known.node, self.tree, self.names, self.db, table);
            probe_impl_self_compat(table, count, own, ty)
        })
    }

    /// Whether an `impl` of the text gives a type with the head `head` the trait `of`.
    pub fn has_impl(&self, of: GlobalDefId, head: ImplTargetKey) -> bool {
        let mut arena = InferTyArena::default();
        let of_trait = |path| self.names.path_tail_ref_in_st(self.tree, path).is_some_and(|name| effective_target_def(name.target) == of);
        let mut impls = self.defs.impls.iter().filter(|item| !item.is_negative && item.trait_path.is_some_and(of_trait));
        impls.any(|item| {
            let (_, ty) = in_arena(&mut arena, |table| self.defs.lower_impl_self_ty(item.node, self.tree, self.names, self.db, table));
            impl_target_key_of_ty(&arena, ty) == head
        })
    }

    fn env(&self) -> SolveEnv<'_, '_> {
        SolveEnv { local_defs: self.defs, st: self.tree, file_res: self.names, db: self.db, owner: NormOwner::NONE }
    }

    /// What an `impl` of the text makes the associated type `name` of the trait `of` for `self_ty`.
    pub fn project(&self, of: GlobalDefId, name: &str, self_ty: InferTyId, args: &[InferTyId], arena: &mut InferTyArena, vars: &mut UnionFindTable) -> Option<InferTyId> {
        let known = |table: &mut InferenceTable| self.defs.project_by_name(of, name, self_ty, args, self.tree, self.names, self.db, table);
        if self.defs.impls.is_empty() {
            return None;
        }
        in_table(arena, vars, known)
    }

    /// The same for the associated type with the number `assoc`.
    #[allow(clippy::too_many_arguments)]
    pub fn project_trait_assoc(
        &self,
        of: GlobalDefId,
        assoc: GlobalDefId,
        self_ty: InferTyId,
        args: &[InferTyId],
        arena: &mut InferTyArena,
        vars: &mut UnionFindTable,
    ) -> Option<InferTyId> {
        in_table(arena, vars, |table| self.defs.project_trait_assoc(of, assoc, self_ty, args, self.tree, self.names, self.db, table))
    }
}
