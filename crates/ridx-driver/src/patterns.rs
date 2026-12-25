/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! What a pattern names: fields, variants and constants, and the variables it declares, with their types.

use super::hir_visitor::literal_variant;
use super::*;

impl<'tcx> HirVisitor<'tcx> {
    pub(crate) fn note_pattern(&mut self, pat: &'tcx hir::Pat<'tcx>) {
        let Some(typeck) = self.typeck else { return };
        match pat.kind {
            hir::PatKind::Binding(..) if pat.span.from_expansion() => self.note_variable_in_macro(pat),
            hir::PatKind::Binding(..) if !typeck.pat_ty(pat).references_error() => {
                if let Some((file, s_line, s_col, e_line, e_col, _)) = resolve_span_coords(self.tcx, pat.span, self.package_root.as_deref()) {
                    let ty = typeck.pat_ty(pat);
                    let owner_path = resolve_owner_from_ty(self.tcx, ty, self.current_param_env());
                    let type_name = text(self.tcx, ty);
                    if type_name.contains("{closure") {
                        self.note_anonymous_type(pat.span, ty);
                    }
                    self.writer.add_type_with_owner(RawType { file, start_line: s_line, start_col: s_col, end_line: e_line, end_col: e_col, type_name }, owner_path);
                    self.note_binding_layout(pat, ty);
                }
            }
            // `Self::SetTrue =>`, `Self::Command(_) =>`: a type-relative path resolved by typeck (a
            // resolved path is a ref through `visit_path`).
            hir::PatKind::Expr(hir::PatExpr { kind: hir::PatExprKind::Path(qpath @ hir::QPath::TypeRelative(_, segment)), hir_id, .. }) => {
                self.note_name_in_pattern(segment.ident.span, typeck.qpath_res(qpath, *hir_id));
            }
            hir::PatKind::TupleStruct(ref qpath @ hir::QPath::TypeRelative(_, segment), ..) => {
                self.note_name_in_pattern(segment.ident.span, typeck.qpath_res(qpath, pat.hir_id));
            }
            hir::PatKind::Struct(ref qpath, fields, _) => {
                if let hir::QPath::TypeRelative(_, segment) = qpath {
                    self.note_name_in_pattern(segment.ident.span, typeck.qpath_res(qpath, pat.hir_id));
                }
                if let Some(variant) = typeck.pat_ty(pat).ty_adt_def().and_then(|adt| literal_variant(adt, typeck.qpath_res(qpath, pat.hir_id))) {
                    for f in fields {
                        if let Some(def) = variant.fields.iter().find(|it| it.name == f.ident.name) {
                            self.note_name_in_pattern(f.ident.span, Res::Def(self.tcx.def_kind(def.did), def.did));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// What a macro's body names in a pattern is recorded there, and is no use where the macro is called.
    fn note_name_in_pattern(&mut self, span: Span, res: Res) {
        if span.from_expansion() {
            self.note_in_macro(span, res, true);
        } else {
            self.add_ref_from_res(span, res);
        }
    }
}
