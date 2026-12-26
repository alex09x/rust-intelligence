/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

pub(crate) fn map_def_kind(kind: hir::def::DefKind) -> RDefKind {
    match kind {
        hir::def::DefKind::Mod => RDefKind::Mod,
        hir::def::DefKind::Struct => RDefKind::Struct,
        hir::def::DefKind::Union => RDefKind::Union,
        hir::def::DefKind::Enum => RDefKind::Enum,
        hir::def::DefKind::Variant => RDefKind::Variant,
        hir::def::DefKind::Trait => RDefKind::Trait,
        hir::def::DefKind::TyAlias => RDefKind::TyAlias,
        hir::def::DefKind::ForeignTy => RDefKind::ForeignTy,
        hir::def::DefKind::TraitAlias => RDefKind::TraitAlias,
        hir::def::DefKind::AssocTy => RDefKind::AssocTy,
        hir::def::DefKind::TyParam => RDefKind::TyParam,
        hir::def::DefKind::Fn => RDefKind::Fn,
        hir::def::DefKind::Const => RDefKind::Const,
        hir::def::DefKind::ConstParam => RDefKind::ConstParam,
        hir::def::DefKind::Static { .. } => RDefKind::Static,
        hir::def::DefKind::Ctor(hir::def::CtorOf::Struct, _) => RDefKind::StructCtor,
        hir::def::DefKind::Ctor(hir::def::CtorOf::Variant, _) => RDefKind::VariantCtor,
        hir::def::DefKind::AssocFn => RDefKind::AssocFn,
        hir::def::DefKind::AssocConst => RDefKind::AssocConst,
        hir::def::DefKind::Macro(_) => RDefKind::Macro,
        hir::def::DefKind::ExternCrate => RDefKind::ExternCrate,
        hir::def::DefKind::Use => RDefKind::Use,
        hir::def::DefKind::ForeignMod => RDefKind::ForeignMod,
        hir::def::DefKind::AnonConst => RDefKind::AnonConst,
        hir::def::DefKind::OpaqueTy => RDefKind::OpaqueTy,
        hir::def::DefKind::Field => RDefKind::Field,
        hir::def::DefKind::LifetimeParam => RDefKind::LifetimeParam,
        hir::def::DefKind::GlobalAsm => RDefKind::GlobalAsm,
        hir::def::DefKind::Impl { .. } => RDefKind::Impl,
        hir::def::DefKind::Closure => RDefKind::Closure,
        _ => RDefKind::Other,
    }
}

pub(crate) fn resolve_span_coords(tcx: TyCtxt<'_>, span: Span, package_root: Option<&Path>) -> Option<(String, u32, u32, u32, u32, bool)> {
    if span.is_dummy() {
        return None;
    }
    let is_macro = span.from_expansion();
    // Remap macro expansions to their outer call-site in source code
    let actual_span = if is_macro { span.source_callsite() } else { span };
    if actual_span.is_dummy() {
        return None;
    }
    let source_map = tcx.sess.source_map();
    let (lo, hi) = (line_and_col(source_map, actual_span.lo()), line_and_col(source_map, actual_span.hi()));
    let full_file = crate::generated::stored_name(&lo.0, source_map.filename_for_diagnostics(&lo.0.name).to_string());
    let file = if let Some(root) = package_root {
        let p = Path::new(&full_file);
        if let Ok(rel) = p.strip_prefix(root) {
            rel.to_string_lossy().into_owned()
        } else {
            full_file
        }
    } else {
        full_file
    };
    Some((file, lo.1 as u32, (lo.2 + 1) as u32, hi.1 as u32, (hi.2 + 1) as u32, is_macro))
}

/// The file, 1-based line and 0-based char column of `pos`, as `SourceMap::lookup_char_pos` gives them, counted within
/// the line. rustc counts every multibyte char of the file before `pos`, twice, and works out a display width on top:
/// in a crate whose files have comments in Cyrillic, indexing one unit spent 12 s of its 15 in those lookups. A file
/// whose text is not loaded goes to `lookup_char_pos`.
pub(crate) fn line_and_col(source_map: &rustc_span::source_map::SourceMap, pos: rustc_span::BytePos) -> (std::sync::Arc<rustc_span::SourceFile>, usize, usize) {
    let sf = source_map.lookup_source_file(pos);
    let rel = sf.relative_position(pos);
    if let (Some(src), Some(idx)) = (sf.src.as_deref(), sf.lookup_line(rel)) {
        use rustc_span::Pos;
        if let Some(text) = src.get(sf.lines()[idx].to_usize()..rel.to_usize()) {
            let col = text.chars().count();
            return (sf, idx + 1, col);
        }
    }
    let loc = source_map.lookup_char_pos(pos);
    (loc.file, loc.line, loc.col.0)
}
