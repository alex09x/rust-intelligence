/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;
use ridx_format::{NOTE_CLOSURE_PARAMS, NOTE_INLAY_TYPE};
use rustc_middle::ty::{self, Ty, TypingEnv};

impl<'tcx> HirVisitor<'tcx> {
    // Resolve the closure through its type. An alias, a later shadowing let and
    // a closure in another scope can all have the same spelling at the call.
    pub(crate) fn note_closure_call(&mut self, callee: &'tcx hir::Expr<'tcx>) {
        let hir::ExprKind::Path(hir::QPath::Resolved(_, path)) = callee.kind else { return };
        let Some(ty) = self.typeck.and_then(|t| t.expr_ty_opt(callee)) else { return };
        let ty::Closure(id, _) = *ty.peel_refs().kind() else { return };
        let Some(local) = id.as_local() else { return };
        let Some(name) = path.segments.last() else { return };
        let body = self.tcx.hir_body_owned_by(local);
        let names = body
            .params
            .iter()
            .map(|p| match p.pat.kind {
                hir::PatKind::Binding(_, _, ident, None) => ident.name.to_string(),
                _ => String::new(),
            })
            .collect::<Vec<_>>();
        if names.iter().any(|n| !n.is_empty()) {
            self.add_note(name.ident.span, NOTE_CLOSURE_PARAMS, names.join(","));
        }
    }

    pub(crate) fn note_anonymous_type(&mut self, span: Span, ty: Ty<'tcx>) {
        let text = match *ty.kind() {
            ty::Closure(_, args) => {
                let closure = args.as_closure();
                let sig = closure.sig().skip_binder();
                let [input] = sig.inputs() else { return };
                let ty::Tuple(fields) = input.kind() else { return };
                let params = fields.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", ");
                let mut label = format!("impl {:?}({params})", closure.kind());
                if !sig.output().is_unit() {
                    label.push_str(&format!(" -> {}", sig.output()));
                }
                label
            }
            ty::Adt(adt, _) if self.tcx.crate_name(adt.did().krate).as_str() == "core" => {
                let path = ty::print::with_no_visible_paths!(ty::print::with_no_trimmed_paths!(self.tcx.def_path_str(adt.did())));
                if !path.starts_with("core::iter::") {
                    return;
                }
                let Some(item) = self.iterator_item(ty) else { return };
                format!("impl Iterator<Item = {item}>")
            }
            _ => return,
        };
        // All links of a method chain share a start. Their ends distinguish them.
        self.add_note(span.shrink_to_hi(), NOTE_INLAY_TYPE, sanitize_type_name(&text));
    }

    fn iterator_item(&self, ty: Ty<'tcx>) -> Option<Ty<'tcx>> {
        let tcx = self.tcx;
        let trait_id = tcx.lang_items().iterator_trait()?;
        let item = *tcx.associated_item_def_ids(trait_id).iter().find(|&&id| tcx.def_kind(id) == hir::def::DefKind::AssocTy && tcx.item_name(id).as_str() == "Item")?;
        let env = TypingEnv::post_analysis(tcx, self.current_body_owner?.to_def_id());
        let projection = Ty::new_projection(tcx, ty::IsRigid::No, item, [ty]);
        let output = tcx.try_normalize_erasing_regions(env, ty::Unnormalized::new(projection)).ok()?;
        (output != projection && !output.references_error()).then_some(output)
    }
}
