/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The members that a path goes on with, for [`super::query_path`]: which of them a type has at the place that is asked about, by its own
//! `impl`s and by the traits in scope there, and how each is shown.

use std::collections::HashSet;
use std::path::Path;

use ridx_format::{DefKind, UseOwner};
use ridx_syntax::name_res::members::Member;
use ridx_syntax::name_res::per_ns::is_descendant_or_eq;
use ridx_syntax::name_res::{
    CrateDefMap, CrateId, Edition, FileNameRes, GlobalDefId, ImplTargetKey, ItemKind as IK, LocalItemId, MergedImplRef, ModuleId, ModuleTree, ResTarget, ResolvedBinding, VisKind,
};
use ridx_syntax::sema_fn::norm_ident;
use ridx_syntax::ty_infer::{InferTyId, InferenceTable, LocalCstDefs, LowerTyEnv, TyDefDb, TyLangItem};
use ridx_syntax::{NodeId, SyntaxKind as K};

use super::parsed::CachedParsed;
use super::query_hidden::HiddenCache;
use super::query_loc::{map_item_kind_to_def_kind, resolve_def_location, write_def_name, written_in};
use super::query_name::{declared, NameTarget};
use super::query_path::PathName;
use super::query_scope::ScopeName;
use super::v5_db::RidxV5ItemDb;
use super::visibility::is_def_visible_from;
use crate::lsp::navigation::type_definition_parse::on_disk;

/// The number of an item: that of the index, or else the one it has in the crate's text.
pub(super) fn number_of(def: GlobalDefId, local: LocalItemId) -> GlobalDefId {
    if def.is_some() || !local.is_some() {
        def
    } else {
        GlobalDefId::new(CrateId::LOCAL_OVERLAY, 0x8000_0000 | local.0)
    }
}

/// The node of an item in the body of a function, which has the number of that.
fn item_in_body(def: GlobalDefId) -> Option<NodeId> {
    (def.is_in_body() && def.index >> 28 == 0x9).then_some(NodeId(def.index & 0x0FFF_FFFF))
}

pub(super) struct Members<'a> {
    /// The index with the text that is read, and with the texts of all files, for questions about types.
    db: &'a RidxV5ItemDb<'a>,
    in_texts: &'a RidxV5ItemDb<'a>,
    dm: &'a CrateDefMap,
    mod_tree: &'a ModuleTree,
    names: &'a FileNameRes,
    /// The module and the node that the path is in.
    module: ModuleId,
    here: NodeId,
    parsed: &'a CachedParsed,
    file: &'a Path,
    hidden: &'a HiddenCache,
    table: InferenceTable,
    /// The arguments that the last name before the `::` is written with.
    arguments: Vec<InferTyId>,
    seen: HashSet<(String, DefKind)>,
    pub found: Vec<PathName>,
}

impl<'a> Members<'a> {
    pub fn new(
        (db, in_texts): (&'a RidxV5ItemDb<'a>, &'a RidxV5ItemDb<'a>),
        (dm, mod_tree): (&'a CrateDefMap, &'a ModuleTree),
        (names, module, here): (&'a FileNameRes, ModuleId, NodeId),
        (parsed, file): (&'a CachedParsed, &'a Path),
        hidden: &'a HiddenCache,
    ) -> Self {
        let table = InferenceTable::new();
        Self { db, in_texts, dm, mod_tree, names, module, here, parsed, file, hidden, table, arguments: Vec::new(), seen: HashSet::new(), found: Vec::new() }
    }

    /// Reads the arguments of the name at byte `name`: `u8` for `Vec::<u8>`.
    pub fn arguments_at(&mut self, name: u32) {
        let (st, no_items) = (self.parsed.tree(), LocalCstDefs::new());
        let segment = st.covering_of(name as usize, K::PathSegment).filter(|&segment| st.range(segment).start == name as usize);
        let Some(list) = segment.and_then(|segment| st.child(segment, K::GenericArgList)) else { return };
        let (file_res, db, local_defs) = (self.names, self.in_texts, &no_items);
        let env = LowerTyEnv { st, file_res, db, local_defs, self_ty: None, impl_owner: None, impl_generics: 0, item_owner: None, in_body: true, sub_map: None };
        for argument in st.children(list).filter(|&node| matches!(st.kind(node), K::TypeArg | K::ConstArg)) {
            let ty = st.children(argument).find(|&node| st.kind(node).is_type()).map(|ty| env.lower_cst_ty(&mut self.table, ty));
            let known = ty.filter(|&ty| ty != InferTyId::UNKNOWN);
            self.arguments.push(known.unwrap_or_else(|| self.table.new_ty_var()));
        }
    }

    /// Adds what a path to `target` goes on with. Returns whether that is known.
    pub fn of_target(&mut self, target: ResTarget, in_use: bool) -> bool {
        match target {
            ResTarget::Def { def, local, kind: IK::Mod | IK::ExternCrate } => self.of_module(number_of(def, local)),
            ResTarget::Def { def, local, kind: IK::Enum } if in_use => self.variants_of(number_of(def, local)),
            // A `use` cannot name the members of other types.
            _ if in_use => true,
            ResTarget::Generic(of) => {
                let bounds = self.names.param_trait_bounds.iter().filter(|bound| bound.param == of && bound.holds_at(self.here));
                self.of_bounds(bounds.map(|bound| bound.trait_def).collect())
            }
            // In a trait, and in an `impl` for all types.
            ResTarget::SelfTy { target: ImplTargetKey::Unknown | ImplTargetKey::Param, trait_def } => trait_def.is_some() && self.of_bounds(vec![trait_def]),
            ResTarget::SelfTy { target, trait_def } => {
                for of in self.dm.with_traits_above(self.db, Some(trait_def).filter(|of| of.is_some()).into_iter().collect()) {
                    let types = self.of_trait(of).into_iter().filter(|member| member.kind == IK::AssocTy);
                    types.for_each(|member| self.add(member, None));
                }
                self.of_type(target)
            }
            ResTarget::Prim(of) => self.of_type(ImplTargetKey::Prim(of)),
            ResTarget::Def { def, local, kind } => {
                let def = number_of(def, local);
                match kind {
                    // Those of the traits above it cannot be named through it.
                    IK::Trait => {
                        self.of_trait(def).into_iter().for_each(|member| self.add(member, None));
                        true
                    }
                    IK::Struct | IK::Enum | IK::Union => self.of_type(ImplTargetKey::Adt(def)),
                    IK::TypeAlias | IK::AssocTy => match self.dm.resolve_alias_target(self.db, def) {
                        Some(target) if target != ImplTargetKey::Unknown => self.of_type_named(target, Some(def)),
                        _ if kind == IK::AssocTy => {
                            let mut bounds = self.bounds_in_where(def);
                            self.in_texts.assoc_ty_trait_bounds(def, &mut bounds);
                            self.of_bounds(bounds)
                        }
                        _ => false,
                    },
                    _ => false,
                }
            }
            ResTarget::Local(_) => false,
        }
    }

    /// What the `where` clauses around the place ask of the associated type `of`: `N::Weight: Zero`.
    fn bounds_in_where(&self, of: GlobalDefId) -> Vec<GlobalDefId> {
        let st = self.parsed.tree();
        let of_path = |path: NodeId| match self.names.path_tail_ref_in_st(st, path)?.target {
            ResTarget::Def { def, local, .. } => Some(number_of(def, local)),
            _ => None,
        };
        let clauses = st.ancestors(self.here).filter_map(|item| st.child(item, K::WhereClause));
        let asked = clauses.flat_map(|clause| st.children(clause)).filter(|&pred| {
            let ty = st.children(pred).find(|&node| st.kind(node).is_type());
            st.kind(pred) == K::WherePred && ty.and_then(|ty| of_path(st.child(ty, K::Path)?)) == Some(of)
        });
        let lists = asked.flat_map(|pred| st.children(pred)).filter(|&node| st.kind(node) == K::TypeBoundList);
        lists.flat_map(|list| st.children(list)).filter_map(|bound| of_path(st.child(bound, K::Path)?)).collect()
    }

    fn variants_of(&mut self, of: GlobalDefId) -> bool {
        self.dm.variants(self.db, of).into_iter().for_each(|variant| self.add(variant, None));
        true
    }

    pub fn of_type(&mut self, of: ImplTargetKey) -> bool {
        self.of_type_named(of, None)
    }

    /// Adds the variants of a type and what it has by its `impl`s: those of traits only where they are in scope. The types that a trait gives
    /// it are not among them: `Vec::Item` is an error. `alias`: the other name that it goes by, `AtomicU8` for `Atomic<u8>`.
    fn of_type_named(&mut self, of: ImplTargetKey, alias: Option<GlobalDefId>) -> bool {
        if matches!(of, ImplTargetKey::Unknown | ImplTargetKey::Param) {
            return false;
        }
        let (mut impls, mut in_scope) = (Vec::new(), Vec::new());
        self.dm.merged_impls_for_target(self.db, of, false, &mut impls);
        self.names.collect_traits_in_scope_at(self.here, &mut in_scope);
        let mut table = std::mem::take(&mut self.table);
        let ty = alias.and_then(|alias| self.declared_type(alias, &mut table)).or_else(|| self.type_with(of, &mut table));
        impls.retain(|of| !of.is_negative && ty.is_none_or(|ty| self.is_impl_for(of, ty, &mut table)));
        // As they stand in the text, `new` and the like first.
        impls.sort_by_key(|of| (of.id.krate.0, of.id.index));
        let mut in_body = Vec::new();
        if let ImplTargetKey::Adt(def) = of {
            self.variants_of(def);
            in_body = self.names.members_in_body(self.parsed.tree(), self.db, self.dm.krate, def);
        }
        let own = impls.iter().filter(|of| !of.trait_def.is_some()).flat_map(|of| self.dm.members_of_impl(self.db, of));
        let in_body_own = in_body.iter().filter(|(_, of_trait)| !of_trait.is_some()).map(|(member, _)| member.clone());
        for member in own.chain(in_body_own).collect::<Vec<_>>() {
            if is_def_visible_from(self.db, self.dm.krate, self.module, self.dm, member.def) {
                self.add(member, None);
            }
        }
        let mut known = HashSet::new();
        in_scope.retain(|&of| known.insert(self.db.canonical_def(of)));
        for of_trait in in_scope {
            let is_same = |of: GlobalDefId| of.is_some() && self.db.canonical_def(of) == self.db.canonical_def(of_trait);
            let by: Vec<&MergedImplRef> = impls.iter().filter(|known| is_same(known.trait_def)).collect();
            let given: Vec<Member> = match by[..] {
                [only] => self.dm.members_of_impl(self.db, only),
                _ => in_body.iter().filter(|(_, of)| is_same(*of)).map(|(member, _)| member.clone()).collect(),
            };
            if !by.is_empty() || !given.is_empty() || ty.is_some_and(|ty| self.has_by_bounds(of_trait, ty, &mut table)) {
                self.of_trait_of_type(of_trait, given);
            }
        }
        true
    }

    /// What the trait `of` declares itself.
    fn of_trait(&self, of: GlobalDefId) -> Vec<Member> {
        let mut members = self.dm.members_of_trait(self.db, of);
        members.extend(self.names.members_in_body(self.parsed.tree(), self.db, self.dm.krate, of).into_iter().map(|(member, _)| member));
        members
    }

    fn is_impl_for(&self, of: &MergedImplRef, ty: InferTyId, table: &mut InferenceTable) -> bool {
        let Some(known) = self.dm.local_impls.impls.get(of.local_impl.0 as usize) else { return self.db.is_impl_for(of.id, ty, table) };
        let text = self.db.changed_texts.get(&(self.dm.krate, known.file));
        text.and_then(|text| self.in_texts.ask(text, |text| Some(text.is_impl_for(known.span_start, ty, &mut table.arena, &mut table.vars)))) != Some(false)
    }

    /// Adds the functions and constants of the trait `of`, as a type has them that gives some of them itself.
    fn of_trait_of_type(&mut self, of: GlobalDefId, given: Vec<Member>) {
        let mut name = String::new();
        if let Some(own) = item_in_body(of).and_then(|item| self.parsed.tree().child(item, K::Name)) {
            name.push_str(norm_ident(self.parsed.tree().text(own)));
        } else {
            let _ = write_def_name(self.db, self.dm, self.parsed, None, of, false, &mut name);
        }
        let mut declared = self.of_trait(of);
        // `Drop::drop` cannot be called.
        let is_drop = self.in_texts.lang_item_of_def(of) == Some(TyLangItem::Drop);
        declared.retain(|member| member.kind != IK::AssocTy && !is_drop && !self.is_hidden(member.def));
        for member in declared {
            let own = given.iter().find(|own| own.name == member.name && own.kind == member.kind).cloned();
            self.add(own.unwrap_or(member), Some(name.clone()));
        }
    }

    /// Whether `ty` has the trait `of` by an `impl` for all types that some bounds hold for.
    fn has_by_bounds(&self, of: GlobalDefId, ty: InferTyId, table: &mut InferenceTable) -> bool {
        let is_for_all = !self.db.ty_tables.blanket_impls(&self.db.canonical_def(of)).is_empty() || self.dm.has_impl_for_all(of);
        is_for_all && {
            let count = self.in_texts.trait_shape(of, &mut Vec::new(), &mut Vec::new());
            let args: Vec<InferTyId> = (0..count).map(|_| table.new_ty_var()).collect();
            let before = table.start_snapshot();
            let has = self.in_texts.solve_trait_obligation(of, ty, &args, &mut table.arena, &mut table.vars);
            table.rollback_to(before);
            has
        }
    }

    /// The type that `def` declares or is another name of, with the arguments that it is written with. The others are not known.
    fn declared_type(&self, def: GlobalDefId, table: &mut InferenceTable) -> Option<InferTyId> {
        let (count, _, ty) = self.in_texts.def_ty(def, &mut table.arena)?;
        let args: Vec<InferTyId> = (0..usize::from(count)).map(|at| self.arguments.get(at).copied().unwrap_or_else(|| table.new_ty_var())).collect();
        Some(table.instantiate(ty, &args))
    }

    /// The same for one with the head `of`.
    fn type_with(&self, of: ImplTargetKey, table: &mut InferenceTable) -> Option<InferTyId> {
        Some(match of {
            ImplTargetKey::Prim(of) => InferTyId::from_prim(of),
            ImplTargetKey::Adt(def) => return self.declared_type(def, table),
            ImplTargetKey::Slice | ImplTargetKey::Ref { .. } | ImplTargetKey::Ptr { .. } => {
                let inner = table.new_ty_var();
                match of {
                    ImplTargetKey::Ref { is_mut } => table.arena.mk_ref(is_mut, inner),
                    ImplTargetKey::Ptr { is_mut } => table.arena.mk_ptr(is_mut, inner),
                    _ => table.arena.mk_slice(inner),
                }
            }
            _ => return None,
        })
    }

    /// Adds what `traits` and those above them have, for a type of which only these are known.
    pub fn of_bounds(&mut self, traits: Vec<GlobalDefId>) -> bool {
        let is_known = !traits.is_empty();
        let mut known = HashSet::new();
        for of in self.dm.with_traits_above(self.db, traits) {
            if known.insert(self.db.canonical_def(of)) {
                self.of_trait(of).into_iter().for_each(|member| self.add(member, None));
            }
        }
        is_known
    }

    /// Adds the items of a module of the crate, those that its `use`s bring in with them.
    fn of_module(&mut self, def: GlobalDefId) -> bool {
        let of_index = || self.dm.scopes.iter().position(|scope| scope.index_def == def).map(|at| ModuleId(at as u32));
        let Some(module) = def.new_module().or_else(of_index) else { return false };
        let is_visible = |item: &ResolvedBinding| matches!(item.vis, VisKind::Public | VisKind::Crate) || is_descendant_or_eq(self.mod_tree, self.module, item.vis_mod);
        let mut items: Vec<Member> = Vec::new();
        for (name, of) in self.dm.scope(module).entries.iter().filter(|(name, _)| !name.as_str().is_empty() && name.as_str() != "_") {
            // Of two items that globs bring in by one name neither can be named.
            for item in [of.types, of.values, of.macros].into_iter().flatten().filter(|item| is_visible(item) && !item.ambiguous) {
                // The index has no number for a module that is new.
                let is_new_module = !item.def.is_some() && item.local_mod.is_some();
                let def = if is_new_module { GlobalDefId::of_new_module(item.local_mod) } else { number_of(item.def, item.local) };
                items.push(Member { name: name.as_str().to_string(), kind: item.kind, def });
            }
        }
        items.retain(|item| module != ModuleId::ROOT || !self.is_from_compiler(item));
        items.sort_by_cached_key(|item| (item.name.to_lowercase(), item.name.clone()));
        items.into_iter().for_each(|item| self.add(item, None));
        true
    }

    /// Whether `item`, at the root of the crate, is the `extern crate std` that the compiler writes there. Since edition 2018 no code can name it.
    fn is_from_compiler(&self, item: &Member) -> bool {
        let is_declared = || {
            let import = self.db.ws.readers().get(self.dm.krate.0 as usize).and_then(|krate| krate.use_by_name(UseOwner::CrateRoot, &item.name));
            import.is_some_and(|import| import.def_index.is_some())
        };
        matches!(item.name.as_str(), "std" | "core") && item.kind == IK::Mod && item.def.krate != self.dm.krate && self.dm.edition != Edition::Edition2015 && !is_declared()
    }

    /// Whether another crate does not show it.
    fn is_hidden(&self, def: GlobalDefId) -> bool {
        def.is_some() && def.krate != CrateId::LOCAL_OVERLAY && self.db.canonical_def(def).krate != self.dm.krate && {
            let place = resolve_def_location(self.db, self.dm, self.file, self.parsed, None, def);
            place.is_some_and(|place| self.hidden.is_doc_hidden(&on_disk(place.file), place.line))
        }
    }

    fn add(&mut self, member: Member, of_trait: Option<String>) {
        let kind = map_item_kind_to_def_kind(member.kind);
        if kind == DefKind::Other || self.seen.contains(&(member.name.clone(), kind)) || self.is_hidden(member.def) {
            return;
        }
        self.seen.insert((member.name.clone(), kind));
        let unknown = NameTarget { indexed: None, place: None };
        let target = declared(self.db, self.dm, self.file, self.parsed, self.parsed.tree(), member.def, LocalItemId::NONE).unwrap_or(unknown);
        // A struct and its constructor are one item, and so are a macro and the function that makes it.
        if self.found.last().is_some_and(|known| known.name.name == member.name && known.name.target == target && target.indexed.is_some()) {
            return;
        }
        let in_body = item_in_body(member.def).map(|item| (self.parsed, item));
        let written = target.place.as_ref().and_then(|_| in_body.or_else(|| self.in_texts.item_in_text(member.def))).and_then(|(text, item)| written_in(text, item));
        self.found.push(PathName { name: ScopeName { name: member.name, kind, target, is_from_glob: false }, of_trait, written });
    }
}
