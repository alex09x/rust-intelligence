/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Whose fields stand between the braces behind a path, in an expression, a pattern and the call of a macro: `Config { size: 1 }`. The path
//! can be another name of the type (`type Small = Config<u8>`), also one that the `impl` around it gives (`Self::Output`).

use super::body_walk::FileResolver;
use super::db::{GlobalDefId, ItemKind};
use super::db_impls::ImplTargetKey;
use super::path_ctx_resolve::RawSeg;
use super::path_res::{FileNameRes, PathCtx, ResTarget};
use super::per_ns::LocalItemId;
use super::type_head_eval::binding_to_res_target;
use crate::sema_fn::norm_ident;
use crate::syntax_kind::SyntaxKind as K;
use crate::token::{Token, TokenKind as T};
use crate::tree::NodeId;

/// The struct, the union or the variant whose fields the braces behind a path have, by the byte that the last name of the path starts at.
/// Neither number is given when that is not known.
pub(super) type FieldOwner = (u32, GlobalDefId, LocalItemId);

impl FileNameRes {
    /// The struct, the union or the variant whose fields stand between the braces behind the path with its last name at byte `name`. `None`
    /// when there is no such path.
    pub fn owner_of_fields_at(&self, name: u32) -> Option<(GlobalDefId, LocalItemId)> {
        self.field_owners.iter().find(|&&(at, ..)| at == name).map(|&(_, def, local)| (def, local))
    }
}

impl FileResolver<'_, '_> {
    /// Records whose fields the braces behind `path`, which stands for `of`, have, and returns it.
    pub(super) fn note_field_owner(&mut self, path: Option<NodeId>, of: Option<ResTarget>) -> GlobalDefId {
        let parts = path.into_iter().flat_map(|path| self.st.children(path).filter(|&part| self.st.kind(part) == K::PathSegment));
        let names: Vec<Token> = parts.filter_map(|part| Some(self.st.own_tokens(part).next()?.1)).collect();
        let Some(name) = names.last() else { return GlobalDefId::NONE };
        self.note_field_owner_at((name.start, name.end), names.len() == 2 && names[0].kind == T::SelfType, of)
    }

    /// The same. `name`: the bytes of the last name of the path. `is_of_self`: that is `Self::name`.
    fn note_field_owner_at(&mut self, name: (u32, u32), is_of_self: bool, of: Option<ResTarget>) -> GlobalDefId {
        let known = |target: ImplTargetKey| if let ImplTargetKey::Adt(def) = target { (def, LocalItemId::NONE) } else { (GlobalDefId::NONE, LocalItemId::NONE) };
        let (def, local) = match of {
            Some(ResTarget::Def { def, local, kind: ItemKind::Struct | ItemKind::Union | ItemKind::Variant }) => (def, local),
            Some(ResTarget::Def { def, kind: ItemKind::TypeAlias, .. }) if def.is_some() => {
                let target = self.ribs.lookup_block_alias_target(def).or_else(|| self.map.resolve_alias_target(self.db, def));
                known(target.unwrap_or(ImplTargetKey::Unknown))
            }
            Some(ResTarget::Def { kind: ItemKind::AssocTy, .. }) if is_of_self => known(self.type_given_here(name)),
            Some(ResTarget::SelfTy { target, .. }) => known(target),
            _ => known(ImplTargetKey::Unknown),
        };
        self.out.field_owners.push((name.0, def, local));
        def
    }

    /// The type that the `impl` around gives for its associated type with the name at the bytes `name`.
    fn type_given_here(&mut self, name: (u32, u32)) -> ImplTargetKey {
        let st = self.st;
        let name = norm_ident(&st.src[name.0 as usize..name.1 as usize]);
        let members = self.ribs.self_ctx.and_then(|of| of.node).and_then(|of| st.child(of, K::ItemList));
        let is_it = |item: &NodeId| st.kind(*item) == K::TypeAlias && st.child(*item, K::Name).is_some_and(|own| norm_ident(st.text(own)) == name);
        let item = members.and_then(|members| st.children(members).filter(is_it).find(|&item| self.node_cfg_enabled(item)));
        let given = item.and_then(|item| st.children(item).find(|&part| st.kind(part).is_type()));
        given.map_or(ImplTargetKey::Unknown, |given| self.type_node_to_target_key(given))
    }

    /// Resolves `label`, the name of a field of `owner` before a `:`.
    pub(super) fn walk_label(&mut self, owner: GlobalDefId, label: Token, ctx: PathCtx) {
        let field = Some(owner).filter(|owner| owner.is_some()).and_then(|owner| self.db.adt_field(owner, norm_ident(label.text(self.st.src))));
        if let Some(def) = field {
            self.emit_ref(label.start, label.end, NodeId(u32::MAX), ResTarget::Def { def, local: LocalItemId::NONE, kind: ItemKind::Field }, ctx, false);
        }
    }

    /// Whose fields the braces behind the path `segs` in the call of a macro have. `of`: what a path of several names stands for.
    pub(super) fn field_owner_in_macro(&mut self, segs: &[RawSeg<'_>], of: Option<ResTarget>) -> GlobalDefId {
        let [.., last] = segs else { return GlobalDefId::NONE };
        let of = match segs {
            [one] if one.tok_kind == T::SelfType => self.ribs.self_ctx.map(|of| ResTarget::SelfTy { target: of.target, trait_def: of.trait_def }),
            // `match config {`
            [one] if self.ribs.lookup_local(self.st.src, one.name).is_some() => None,
            [one] => self.lookup_bare_all_ns(one.name).types.and_then(binding_to_res_target),
            _ => of,
        };
        let has_fields = |of: &ResTarget| {
            let kinds = [ItemKind::Struct, ItemKind::Union, ItemKind::Variant, ItemKind::TypeAlias, ItemKind::AssocTy];
            matches!(of, ResTarget::SelfTy { .. }) || matches!(of, ResTarget::Def { kind, .. } if kinds.contains(kind))
        };
        let is_of_self = segs.len() == 2 && segs[0].tok_kind == T::SelfType;
        of.filter(has_fields).map_or(GlobalDefId::NONE, |of| self.note_field_owner_at((last.start, last.end), is_of_self, Some(of)))
    }
}
