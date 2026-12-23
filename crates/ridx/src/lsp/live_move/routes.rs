/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Follow named imports and public re-exports using actual workspace modules.
//! No search by short name. All steps must resolve uniquely and stay within
//! the work budget, including when two globs export one another.
use super::{
    members::unique,
    surface::{self, Access, Kind},
    *,
};
use crate::lsp::intelligence::use_tree;
use ridx_syntax::{SyntaxKind as K, SyntaxTree};

pub(super) struct Import {
    pub leaf: use_tree::Leaf,
    pub public: bool,
}

pub(super) fn imports(t: &SyntaxTree<'_>) -> Vec<Import> {
    let mut out = Vec::new();
    for node in t.children(t.root()).filter(|&n| t.kind(n) == K::Use && !surface::conditional(t, n)) {
        let public = t.child(node, K::Visibility).is_some_and(|vis| t.text(vis) == "pub");
        for (_, tree) in use_tree::level_uses(t.text(node), (0, t.text(node).len())) {
            out.extend(use_tree::bare_leaves(&tree).into_iter().map(|leaf| Import { leaf, public }));
        }
    }
    out
}

impl Import {
    fn prefix(&self) -> Option<&str> {
        if self.leaf.glob {
            Some(&self.leaf.path)
        } else {
            self.leaf.path.rsplit_once("::").map(|(p, _)| p)
        }
    }
}

impl Source {
    pub(super) fn parent_files(&self) -> Option<[PathBuf; 2]> {
        let (_, parents) = self.module.split_last()?;
        let dir = parents.iter().fold(self.base.clone(), |p, s| p.join(s));
        Some(if parents.is_empty() { [dir.join("lib.rs"), dir.join("main.rs")] } else { [dir.with_extension("rs"), dir.join("mod.rs")] })
    }
    pub(super) fn imported_files(&self, ws: &WorkspaceIndex) -> BTreeSet<PathBuf> {
        let mut paths = BTreeSet::new();
        let types: BTreeSet<_> = self.api.accesses.iter().map(|a| a.ty.as_str()).collect();
        let uses = self.routes.iter().filter(|i| i.public || i.leaf.glob || i.leaf.name.as_deref().is_some_and(|n| types.contains(n))).filter_map(Import::prefix);
        let qualified = types.iter().filter_map(|ty| ty.rsplit_once("::").map(|(prefix, _)| prefix));
        for prefix in qualified.chain(uses).take(32) {
            let mut parts = prefix.strip_prefix("::").unwrap_or(prefix).split("::");
            let Some(first) = parts.next() else { continue };
            let (base, module) = if let Some(local) = self.local_module(prefix) {
                (self.base.clone(), local)
            } else if self.externs.contains(first) && self.may_start_at_a_crate(prefix) {
                let dirs: BTreeSet<_> = ws
                    .readers()
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.crate_name() == first)
                    .filter_map(|(i, _)| ws.source_root_at(i))
                    .filter(|p| p.starts_with(&self.root))
                    .collect();
                let Some(dir) = unique(dirs.into_iter()) else { continue };
                (dir.join("src"), parts.map(String::from).collect())
            } else if self.module.is_empty() && self.modules.iter().any(|m| m == first) {
                (self.base.clone(), prefix.split("::").map(String::from).collect())
            } else {
                continue;
            };
            if !module.iter().all(|s| surface::plain(s)) {
                continue;
            }
            let dir = module.iter().fold(base, |p, s| p.join(s));
            let files = if module.is_empty() { [dir.join("lib.rs"), dir.join("main.rs")] } else { [dir.with_extension("rs"), dir.join("mod.rs")] };
            paths.extend(files);
        }
        paths
    }

    pub(super) fn points_to(&self, prefix: &str, target: &Source) -> bool {
        if self.root != target.root {
            return false;
        }
        if self.base != target.base && !self.externs.contains(&target.krate) {
            return false;
        }
        self.binds(prefix, target, &target.krate) || (self.base == target.base && self.module.is_empty() && prefix.split("::").eq(target.module.iter().map(String::as_str)))
    }
}

type Owner<'a> = (&'a Source, &'a str);

impl Moves {
    fn resolve<'a>(&'a self, src: &'a Source, name: &str, public: bool, budget: &mut usize) -> Option<Owner<'a>> {
        *budget = budget.checked_sub(1)?;
        if let Some((prefix, tail)) = name.rsplit_once("::") {
            let dest = unique(self.sources.values().chain(self.clients.values()).filter(|other| src.points_to(prefix, other)))?;
            return self.resolve(dest, tail, !std::ptr::eq(dest, src), budget);
        }
        let mut local = src.api.declarations.iter().filter(|d| d.kind == Kind::Struct && d.name == name);
        if let Some(d) = local.next() {
            return (local.next().is_none() && (!public || d.public)).then_some((src, &d.name));
        }
        if src.items.iter().any(|i| i.name == name) {
            return None;
        }
        let explicit = src.routes.iter().any(|i| i.leaf.name.as_deref() == Some(name));
        let mut found: Option<Owner<'a>> = None;
        for import in src.routes.iter().filter(|i| if explicit { i.leaf.name.as_deref() == Some(name) } else { i.leaf.glob }) {
            if public && !import.public {
                continue;
            }
            let prefix = import.prefix()?;
            let next = if import.leaf.glob { name } else { import.leaf.path.rsplit_once("::")?.1 };
            let dest = unique(self.sources.values().chain(self.clients.values()).filter(|other| src.points_to(prefix, other)))?;
            let Some(hit) = self.resolve(dest, next, true, budget) else {
                if explicit || *budget == 0 {
                    return None;
                }
                continue;
            };
            if found.is_some_and(|(s, n)| !std::ptr::eq(hit.0, s) || hit.1 != n) {
                return None;
            }
            found = Some(hit);
        }
        found
    }

    pub(super) fn owner<'a>(&'a self, src: &'a Source, a: &Access) -> Option<Owner<'a>> {
        let mut budget = 32;
        let (mut target, mut owner) = self.resolve(src, &a.ty, false, &mut budget)?;
        for (kind, name) in &a.steps {
            let decl = unique(target.api.declarations.iter().filter(|d| d.kind == *kind && d.name == *name && d.owner == owner && src.visible(target, d)))?;
            let ty = decl.output.as_deref()?;
            if ty == "Self" {
                continue;
            }
            if target.api.parameters.get(owner).is_some_and(|ps| ps.iter().any(|p| p == ty)) {
                return None;
            }
            (target, owner) = self.resolve(target, ty, false, &mut budget)?;
        }
        Some((target, owner))
    }
}
