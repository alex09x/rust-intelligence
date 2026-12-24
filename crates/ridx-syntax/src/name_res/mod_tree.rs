/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Flat arena-backed crate module tree (`ModuleTree`) constructed from parsed `.rs` files
//! (`mod foo;`, inline `mod foo { ... }`, `#[path = "..."]`, `#[cfg(...)]` / `#![cfg(...)]` /
//! `#[cfg_attr(...)]`, and `#[macro_use]` / item-position `macro_rules!` wrappers).

use super::attr::{eval_inner_attrs, eval_outer_attrs};
use super::db::{CrateId, Edition, FileId, ItemDb, ModuleId, SourceDb, VisKind};
use super::mod_builder::Builder;
use crate::sema_fn::norm_ident;
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

pub const MOD_FLAG_INLINE: u8 = 1 << 0;
pub const MOD_FLAG_UNRESOLVED: u8 = 1 << 1;
pub const MOD_FLAG_NO_IMPLICIT_PRELUDE: u8 = 1 << 2;
pub const MOD_FLAG_MACRO_USE: u8 = 1 << 3;
/// Out-of-line `mod foo;` resolved to `<dir>/foo.rs` (Rust 2018 non-`mod.rs` layout):
/// normal submodules search `<dir>/foo/`, whereas `#[path = "..."]` resolves from `<dir>/`.
pub const MOD_FLAG_NON_MOD_RS: u8 = 1 << 4;

/// Compact 64-byte flat descriptor of one module inside [`ModuleTree::modules`].
#[derive(Clone, Copy, Debug)]
pub struct ModuleData {
    pub id: ModuleId,
    pub parent: ModuleId,
    pub file: FileId,
    pub decl_file: FileId,
    /// `NodeId` of `K::Module` when inline (`mod foo { ... }`), or `u32::MAX` for a file root.
    pub inline_node: u32,
    pub decl_start: u32,
    pub decl_end: u32,
    pub(super) name_start: u32,
    pub(super) name_end: u32,
    pub(super) crate_path_start: u32,
    pub(super) crate_path_end: u32,
    pub(super) dir_start: u32,
    pub(super) dir_end: u32,
    pub(super) children_start: u32,
    pub(super) children_len: u32,
    pub vis: VisKind,
    pub flags: u8,
}

impl ModuleData {
    #[inline]
    pub const fn is_inline(&self) -> bool {
        (self.flags & MOD_FLAG_INLINE) != 0
    }

    #[inline]
    pub const fn is_unresolved(&self) -> bool {
        (self.flags & MOD_FLAG_UNRESOLVED) != 0
    }

    #[inline]
    pub const fn has_no_implicit_prelude(&self) -> bool {
        (self.flags & MOD_FLAG_NO_IMPLICIT_PRELUDE) != 0
    }

    #[inline]
    pub const fn is_non_mod_rs(&self) -> bool {
        (self.flags & MOD_FLAG_NON_MOD_RS) != 0
    }
}

/// One child edge in [`ModuleTree::children`].
#[derive(Clone, Copy, Debug)]
pub struct ModChild {
    pub child: ModuleId,
    pub(super) name_start: u32,
    pub(super) name_end: u32,
    pub vis: VisKind,
}

/// Non-fatal module-tree discovery diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModDiag {
    DisabledCrateRoot { file: FileId },
    UnresolvedModFile { parent: ModuleId, name: String, tried_primary: String, tried_mod_rs: Option<String> },
    AmbiguousModFile { parent: ModuleId, name: String, chosen: FileId, alternate: FileId },
    CyclicModFile { parent: ModuleId, name: String, file: FileId },
    DuplicateModDecl { parent: ModuleId, name: String },
}

/// Flat, arena-allocated module hierarchy of one crate.
#[derive(Clone, Debug)]
pub struct ModuleTree {
    pub krate: CrateId,
    pub edition: Edition,
    pub no_std: bool,
    pub no_core: bool,
    pub modules: Vec<ModuleData>,
    pub(super) children: Vec<ModChild>,
    /// Sorted by `(file.0, is_inline, decl_start)` for `O(log N)` file -> module lookup.
    pub(super) file_to_modules: Vec<(FileId, ModuleId)>,
    pub(super) strings: String,
    pub diagnostics: Vec<ModDiag>,
}

impl ModuleTree {
    /// Builds the module tree of `krate` starting at `root_file`, parsing each reached `.rs` file once.
    pub fn build(db: &dyn ItemDb, sources: &dyn SourceDb, krate: CrateId, root_file: FileId) -> Self {
        Self::build_cached(db, sources, krate, root_file, |_| None)
    }

    /// Builds the module tree reusing caller-supplied pre-parsed [`SyntaxTree`]s when available.
    pub fn build_cached<'t>(db: &dyn ItemDb, sources: &dyn SourceDb, krate: CrateId, root_file: FileId, mut get_tree: impl FnMut(FileId) -> Option<&'t SyntaxTree<'t>>) -> Self {
        Builder::new(db, sources, krate, Some(&mut get_tree)).run(root_file)
    }

    pub(super) fn build_capturing_trees<'s>(
        db: &'s dyn ItemDb,
        sources: &'s dyn SourceDb,
        krate: CrateId,
        root_file: FileId,
    ) -> (Self, std::collections::HashMap<FileId, SyntaxTree<'s>>) {
        Builder::<'s, 's>::new(db, sources, krate, None).run_capturing(root_file)
    }

    #[inline]
    pub fn module(&self, id: ModuleId) -> &ModuleData {
        &self.modules[id.0 as usize]
    }

    #[inline]
    pub fn name(&self, id: ModuleId) -> &str {
        let m = self.module(id);
        &self.strings[m.name_start as usize..m.name_end as usize]
    }

    #[inline]
    pub fn crate_path(&self, id: ModuleId) -> &str {
        let m = self.module(id);
        &self.strings[m.crate_path_start as usize..m.crate_path_end as usize]
    }

    /// Directory searched for default submodules (`mod sub;`) declared inside `id`.
    #[inline]
    pub fn dir_path(&self, id: ModuleId) -> &str {
        let m = self.module(id);
        &self.strings[m.dir_start as usize..m.dir_end as usize]
    }

    /// Directory against which explicit `#[path = "..."]` attributes inside `id` resolve.
    #[inline]
    pub fn attr_base_dir(&self, id: ModuleId) -> &str {
        let m = self.module(id);
        let dir = &self.strings[m.dir_start as usize..m.dir_end as usize];
        if m.is_non_mod_rs() {
            parent_dir_str(dir)
        } else {
            dir
        }
    }

    #[inline]
    pub fn children(&self, id: ModuleId) -> &[ModChild] {
        let m = self.module(id);
        let s = m.children_start as usize;
        &self.children[s..s + m.children_len as usize]
    }

    #[inline]
    pub fn child_name(&self, edge: &ModChild) -> &str {
        &self.strings[edge.name_start as usize..edge.name_end as usize]
    }

    /// Finds direct child module `name` of `parent`.
    pub fn find_child(&self, parent: ModuleId, name: &str) -> Option<ModuleId> {
        let target = norm_ident(name);
        self.children(parent).iter().find(|e| self.child_name(e) == target).map(|e| e.child)
    }

    /// Resolves a module path like `"crate::sync::mpsc"` or `"sync::mpsc"` from crate root.
    pub fn find_by_path(&self, path: &str) -> Option<ModuleId> {
        if self.modules.is_empty() {
            return None;
        }
        let mut cur = ModuleId::ROOT;
        for seg in path.split("::").filter(|s| !s.is_empty()) {
            if seg == "crate" {
                cur = ModuleId::ROOT;
            } else {
                cur = self.find_child(cur, seg)?;
            }
        }
        Some(cur)
    }

    /// Returns all `ModuleId`s backed by `file` (file-root module first, followed by inline modules).
    pub fn modules_for_file(&self, file: FileId) -> impl Iterator<Item = ModuleId> + '_ {
        let start = self.file_to_modules.partition_point(|&(f, _)| f < file);
        let end = self.file_to_modules[start..].partition_point(|&(f, _)| f == file) + start;
        self.file_to_modules[start..end].iter().map(|&(_, m)| m)
    }

    /// The module of `file` that the byte `at` of `st` is in: the file's own, or an inline one. By the names of the modules,
    /// as this tree is kept over edits that move them. The module around an inline one that a `#[cfg]` leaves out.
    pub fn module_around(&self, db: &dyn ItemDb, st: &SyntaxTree<'_>, file: FileId, at: u32) -> Option<ModuleId> {
        self.walk_inward(db, st, file, at).map(|(module, _)| module)
    }

    /// [`Self::module_around`], but nothing for a place inside an inline module that is not in this tree.
    pub fn compiled_module_around(&self, db: &dyn ItemDb, st: &SyntaxTree<'_>, file: FileId, at: u32) -> Option<ModuleId> {
        self.walk_inward(db, st, file, at).filter(|&(_, is_innermost)| is_innermost).map(|(module, _)| module)
    }

    /// The last module on the way from the root of `st` to the byte `at` that this tree has, and whether that is all the way.
    fn walk_inward(&self, db: &dyn ItemDb, st: &SyntaxTree<'_>, file: FileId, at: u32) -> Option<(ModuleId, bool)> {
        let mut module = self.modules_for_file(file).next()?;
        let mut items = st.root();
        let is_inside = |body| (st.range(body).start + 1..st.range(body).end).contains(&(at as usize));
        while let Some((inner, body)) = st.children(items).filter(|&n| st.kind(n) == SyntaxKind::Module).find_map(|n| {
            let body = st.child(n, SyntaxKind::ItemList).filter(|&body| is_inside(body))?;
            Some((n, body))
        }) {
            // The one of that name can be another declaration, for another platform.
            let mut attrs = eval_outer_attrs(st, inner, db, self.krate);
            eval_inner_attrs(st, body, db, self.krate, &mut attrs);
            let known = st.child(inner, SyntaxKind::Name).filter(|_| attrs.enabled).and_then(|name| self.find_child(module, st.text(name)));
            let Some(known) = known else { return Some((module, false)) };
            (module, items) = (known, body);
        }
        Some((module, true))
    }
}

#[inline]
pub(super) fn parent_dir_str(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(idx) => &path[..idx],
        None => "",
    }
}

#[inline]
fn push_norm_segment(buf: &mut String, part: &str, is_abs: bool) {
    match part {
        "" | "." => {}
        ".." => {
            if is_abs {
                if buf.len() > 1 {
                    let slash = buf.rfind('/').unwrap_or(0);
                    buf.truncate(slash.max(1));
                }
                return;
            }
            if let Some(slash) = buf.rfind('/') {
                if &buf[slash + 1..] != ".." {
                    buf.truncate(slash);
                    return;
                }
            } else if !buf.is_empty() && buf != ".." {
                buf.clear();
                return;
            }
            if !buf.is_empty() {
                buf.push('/');
            }
            buf.push_str("..");
        }
        normal => {
            if !buf.is_empty() && buf != "/" {
                buf.push('/');
            }
            buf.push_str(normal);
        }
    }
}

/// Joins `base_dir`, `rel`, and `suffix` into `out` as a normalized `/` path with zero extra allocs.
/// When `rel` is an absolute path (`/`-rooted), `base_dir` is ignored and the leading `/` is preserved.
pub fn join_norm_into(out: &mut String, base_dir: &str, rel: &str, suffix: &str) {
    out.clear();
    let rel_is_abs = rel.starts_with('/');
    let is_abs = rel_is_abs || base_dir.starts_with('/');
    if is_abs {
        out.push('/');
    }
    if !rel_is_abs {
        for part in base_dir.split(['/', '\\']) {
            push_norm_segment(out, part, is_abs);
        }
    }
    let mut rel_it = rel.split(['/', '\\']).peekable();
    while let Some(part) = rel_it.next() {
        if rel_it.peek().is_none() && !suffix.is_empty() {
            if suffix.starts_with('/') {
                push_norm_segment(out, part, is_abs);
                for sp in suffix.split('/') {
                    push_norm_segment(out, sp, is_abs);
                }
            } else {
                push_norm_segment(out, part, is_abs);
                out.push_str(suffix);
            }
        } else {
            push_norm_segment(out, part, is_abs);
        }
    }
}

/// Convenience wrapper returning a normalized joined `/` path.
pub fn join_norm_path(base_dir: &str, rel: &str) -> String {
    let mut out = String::with_capacity(base_dir.len() + rel.len() + 1);
    join_norm_into(&mut out, base_dir, rel, "");
    out
}
