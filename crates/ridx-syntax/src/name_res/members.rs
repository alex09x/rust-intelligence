/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! All that an `impl`, a trait and an enum have, for a list of what can stand behind a path. They are those of the text where a file has
//! other items than the index.

use super::db::{CrateId, GlobalDefId, ItemDb, ItemKind};
use super::def_collect_items::parse_enum_variants;
use super::def_map::CrateDefMap;
use super::dirty_overlay::MergedImplRef;
use super::path_res::{FileNameRes, ResTarget};
use crate::sema_fn::norm_ident;
use crate::{NodeId, SyntaxKind as K, SyntaxTree};

/// A member or a variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub kind: ItemKind,
    pub def: GlobalDefId,
}

impl CrateDefMap {
    fn members(&self, db: &dyn ItemDb, of: GlobalDefId, in_text: Option<(u32, u16)>) -> Vec<Member> {
        if let Some((start, len)) = in_text {
            let members = &self.local_impls.assoc_items[start as usize..start as usize + usize::from(len)];
            return members.iter().map(|member| Member { name: self.local_impls.assoc_name(member).to_string(), kind: member.kind, def: member.def }).collect();
        }
        let mut members = Vec::new();
        db.assoc_items(of, &mut members);
        members.into_iter().map(|member| Member { name: member.name.to_string(), kind: member.kind, def: member.id }).collect()
    }

    pub fn members_of_impl(&self, db: &dyn ItemDb, of: &MergedImplRef) -> Vec<Member> {
        let in_text = self.local_impls.impls.iter().find(|known| of.local_impl.is_some() && known.id == of.local_impl);
        self.members(db, of.id, in_text.map(|known| (known.assoc_start, known.assoc_len)))
    }

    /// Those that the trait `of` declares itself.
    pub fn members_of_trait(&self, db: &dyn ItemDb, of: GlobalDefId) -> Vec<Member> {
        let in_text = self.local_impls.trait_assocs.iter().find(|(item, ..)| self.items[item.0 as usize].index_def == of);
        self.members(db, of, in_text.map(|&(_, start, len)| (start, len)))
    }

    /// `traits`, and those above them.
    pub fn with_traits_above(&self, db: &dyn ItemDb, mut traits: Vec<GlobalDefId>) -> Vec<GlobalDefId> {
        let mut next = 0;
        while let Some(&of) = traits.get(next) {
            next += 1;
            let mut above = Vec::new();
            if let Some((item, ..)) = self.local_impls.trait_assocs.iter().find(|(item, ..)| self.items[item.0 as usize].index_def == of) {
                above.extend(self.local_impls.local_trait_supers.iter().filter(|(below, _)| below == item).map(|&(_, above)| above));
            } else {
                db.trait_supertraits(of, &mut above);
            }
            for of in above {
                if of.is_some() && !traits.contains(&of) {
                    traits.push(of);
                }
            }
        }
        traits
    }

    /// Whether the text has an `impl` of the trait `of` for the types that some bounds hold for: `impl<T: Display> Shown for T`.
    pub fn has_impl_for_all(&self, of: GlobalDefId) -> bool {
        self.local_impls.impls.iter().any(|known| known.target == super::db_impls::ImplTargetKey::Param && known.trait_def == of && !known.is_negative)
    }

    pub fn variants(&self, db: &dyn ItemDb, of: GlobalDefId) -> Vec<Member> {
        if let Some(own) = self.items.iter().find(|item| item.kind == ItemKind::Enum && item.file.is_some() && item.index_def == of) {
            let variants = self.items.iter().filter(|item| item.kind == ItemKind::Variant && item.parent_enum == own.id);
            return variants.map(|item| Member { name: self.item_name(item.id).to_string(), kind: item.kind, def: item.index_def }).collect();
        }
        let mut variants = Vec::new();
        db.enum_variants(of, &mut variants);
        let is_variant = |found: &super::db::IndexedDef<'_>| found.kind == ItemKind::Variant;
        variants.into_iter().filter(is_variant).map(|found| Member { name: found.name.to_string(), kind: found.kind, def: found.id }).collect()
    }
}

impl FileNameRes {
    /// What the type or the trait `of` has that is declared in the body of a function: its variants, its own members, and those of its
    /// `impl`s with the trait of each.
    pub fn members_in_body(&self, tree: &SyntaxTree<'_>, db: &dyn ItemDb, krate: CrateId, of: GlobalDefId) -> Vec<(Member, GlobalDefId)> {
        if !of.is_in_body() || of.index >> 28 != 0x9 {
            return Vec::new();
        }
        let item = NodeId(of.index & 0x0FFF_FFFF);
        let numbered = |kind: u32, at: u32| GlobalDefId::new(CrateId::LOCAL_OVERLAY, kind << 28 | at);
        let members_of = |owner: NodeId| {
            let members = tree.child(owner, K::ItemList).into_iter().flat_map(|list| tree.children(list));
            members.filter_map(|node| {
                let kind = match tree.kind(node) {
                    K::Fn => ItemKind::AssocFn,
                    K::Const => ItemKind::AssocConst,
                    K::TypeAlias => ItemKind::AssocTy,
                    _ => return None,
                };
                Some(Member { name: norm_ident(tree.text(tree.child(node, K::Name)?)).to_string(), kind, def: numbered(0x9, node.0) })
            })
        };
        let mut found = Vec::new();
        match tree.kind(item) {
            K::Trait => found.extend(members_of(item).map(|member| (member, GlobalDefId::NONE))),
            K::Enum => {
                let variants = tree.child(item, K::TokenTree).map(|body| parse_enum_variants(tree.src, tree.tokens_of(body), db, krate)).unwrap_or_default();
                let variant = |(name, _, start, _): (&str, bool, u32, u32)| Member { name: name.to_string(), kind: ItemKind::Variant, def: numbered(0xA, start) };
                found.extend(variants.into_iter().map(|declared| (variant(declared), GlobalDefId::NONE)));
            }
            _ => {}
        }
        let named_by = |ty: NodeId| match self.path_tail_ref_in_st(tree, tree.child(ty, K::Path)?)?.target {
            ResTarget::Def { def, .. } => Some(def),
            _ => None,
        };
        for owner in (0..tree.nodes.len() as u32).map(NodeId).filter(|&node| tree.kind(node) == K::Impl) {
            let types: Vec<NodeId> = tree.children(owner).filter(|&node| tree.kind(node).is_type()).collect();
            if types.last().and_then(|&ty| named_by(ty)) == Some(of) {
                let of_trait = if types.len() > 1 { named_by(types[0]).unwrap_or(GlobalDefId::NONE) } else { GlobalDefId::NONE };
                found.extend(members_of(owner).map(|member| (member, of_trait)));
            }
        }
        found
    }
}
