/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The types that the index has of expressions.

use super::*;
use rustc_middle::ty::TypeVisitableExt;

/// The name that the path `expr` is, if it is one name.
fn name_of(expr: &hir::Expr<'_>) -> Option<Span> {
    match expr.kind {
        hir::ExprKind::Path(hir::QPath::Resolved(None, hir::Path { segments: [name], .. })) => Some(name.ident.span),
        _ => None,
    }
}

impl<'tcx> HirVisitor<'tcx> {
    /// Records the type of `expr` where the source has it. A macro that takes the name of a variable makes an expression of its own of it,
    /// and one for all mentions of the name in a format string.
    pub(crate) fn add_type_of(&mut self, expr: &'tcx hir::Expr<'tcx>) {
        let name = name_of(expr);
        // The code of a derive is not where the names are that it takes.
        let given = name.filter(|name| !name.from_expansion() && expr.span.source_callsite().contains(*name));
        let span = if expr.span.from_expansion() { given } else { Some(expr.span) };
        // In a crate with errors a type that failed is `{type error}`: left out, not a type to show.
        let ty = self.typeck.and_then(|typeck| typeck.expr_ty_opt(expr)).filter(|ty| !ty.references_error());
        let (Some(span), Some(ty)) = (span, ty) else { return };
        let (mut owner_path, mut type_name) = (None, String::new());
        for span in std::iter::once(span).chain(name.map(|name| format_refs::same_in_string(self.tcx, name)).unwrap_or_default()) {
            // A name that a macro uses twice is one place.
            if expr.span.from_expansion() && !self.typed_names.insert(span) {
                continue;
            }
            let Some((file, start_line, start_col, end_line, end_col, _)) = resolve_span_coords(self.tcx, span, self.package_root.as_deref()) else { continue };
            if type_name.is_empty() {
                (owner_path, type_name) = (resolve_owner_from_ty(self.tcx, ty, self.current_param_env()), text(self.tcx, ty));
            }
            if matches!(expr.kind, hir::ExprKind::MethodCall(..)) && type_name.contains("{closure") {
                self.note_anonymous_type(expr.span, ty);
            }
            self.writer.add_type_with_owner(RawType { file, start_line, start_col, end_line, end_col, type_name: type_name.clone() }, owner_path.clone());
        }
    }
}
