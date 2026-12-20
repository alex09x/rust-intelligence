/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Resolve explicit parameter types against changed declarations, also in
//! consumers whose own source is still identical to the published index.
use super::{
    surface::{Access, Decl, Kind},
    *,
};

fn location(path: &Path, src: &Source, start: usize, end: usize) -> Value {
    json!({"uri":path_to_uri(&path.to_string_lossy()),"range":src.range(start,end)})
}

fn unique<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let found = items.next()?;
    items.next().is_none().then_some(found)
}

fn same_label(d: &Decl, label: &str) -> bool {
    d.name == label || d.via_trait.as_deref().is_some_and(|tr| label.strip_prefix(&d.name).and_then(|s| s.strip_prefix("(as ")).and_then(|s| s.strip_suffix(')')) == Some(tr))
}

impl Source {
    pub(super) fn imported_files(&self, ws: &WorkspaceIndex) -> BTreeSet<PathBuf> {
        let mut paths = BTreeSet::new();
        let types: BTreeSet<_> = self.api.accesses.iter().filter(|a| a.kind == Kind::Struct).map(|a| a.ty.as_str()).collect();
        for leaf in self.imports.iter().filter(|l| l.name.as_deref().is_some_and(|name| types.contains(name))).take(16) {
            let Some((prefix, _)) = leaf.path.rsplit_once("::") else { continue };
            let mut parts = prefix.split("::");
            let Some(first) = parts.next() else { continue };
            let mut dir = match first {
                "crate" => self.base.clone(),
                "self" | "super" => continue,
                dep if self.externs.contains(dep) => {
                    let dirs: BTreeSet<_> = ws
                        .readers()
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| r.crate_name() == dep)
                        .filter_map(|(i, _)| ws.source_root_at(i))
                        .filter(|root| root.starts_with(&self.root))
                        .collect();
                    let Some(root) = unique(dirs.into_iter()) else { continue };
                    root.join("src")
                }
                _ => continue,
            };
            for part in parts {
                dir.push(part);
            }
            let files = if dir.ends_with("src") { [dir.join("lib.rs"), dir.join("main.rs")] } else { [dir.with_extension("rs"), dir.join("mod.rs")] };
            for file in files {
                if ws.source_hash_for_file(&file.to_string_lossy()).is_some() {
                    paths.insert(file);
                }
            }
        }
        paths
    }

    fn owner_name<'a>(&self, target: &'a Source, ty: &str) -> Option<&'a str> {
        if self.root != target.root {
            return None;
        }
        let local = std::ptr::eq(self, target);
        let name = if local {
            ty
        } else {
            if self.items.iter().any(|i| i.name == ty) {
                return None;
            }
            if self.base != target.base && !self.externs.contains(&target.krate) {
                return None;
            }
            let leaf = unique(self.imports.iter().filter(|l| l.name.as_deref() == Some(ty)))?;
            let (prefix, name) = leaf.path.rsplit_once("::")?;
            if !self.binds(prefix, target, &target.krate) {
                return None;
            }
            name
        };
        let decl = unique(target.api.declarations.iter().filter(|d| d.kind == Kind::Struct && d.name == name))?;
        (local || decl.public).then_some(&decl.name)
    }

    fn visible(&self, target: &Source, d: &Decl) -> bool {
        if std::ptr::eq(self, target) {
            return true;
        }
        d.public
            && d.via_trait.as_ref().is_none_or(|tr| self.imports.iter().any(|l| l.path.rsplit_once("::").is_some_and(|(p, n)| n == tr && self.binds(p, target, &target.krate))))
    }

    fn matches_use(&self, target: &Source, decl: &Decl, a: &Access) -> bool {
        a.kind == decl.kind
            && (decl.kind == Kind::Struct || self.doc.text[a.range.clone()] == decl.name)
            && self.owner_name(target, &a.ty) == Some(decl.owner.as_str())
            && self.visible(target, decl)
    }
}

impl Moves {
    fn providers(&self) -> impl Iterator<Item = (&PathBuf, &Source)> {
        self.sources.iter().chain(self.clients.iter().filter(|(_, src)| src.api.overlaid))
    }

    pub(super) fn refresh_clients(&mut self, roots: &[(PathBuf, WorkspaceIndex)], ov: &OverlayManager) {
        let changed_rules = self.sources.values().any(|s| !s.changed_rules.is_empty());
        if !changed_rules && !self.sources.values().any(|s| s.api.overlaid || s.api.declarations.iter().any(|d| d.kind == Kind::Struct)) {
            self.clients.clear();
            return;
        }
        let open: BTreeSet<_> = ov.open_file_paths().into_iter().map(|p| ridx_format::canonicalize_best_effort(Path::new(&p))).collect();
        self.clients.retain(|p, s| open.contains(p) && !self.sources.contains_key(p) && ov.get(&p.to_string_lossy()).is_some_and(|doc| doc.content_hash == s.doc.content_hash));
        let mut remaining = 2_000_000usize.saturating_sub(self.clients.values().map(|s| s.doc.text.len()).sum::<usize>());
        for p in open {
            if self.clients.len() >= MAX_FILES {
                break;
            }
            if self.clients.contains_key(&p) || self.sources.contains_key(&p) {
                continue;
            }
            let Some(doc) = ov.get(&p.to_string_lossy()) else { continue };
            if doc.text.len() > remaining || !(doc.text.contains("use") || changed_rules && doc.text.contains('!')) {
                continue;
            }
            let Some((root, ws)) = roots.iter().filter(|(root, _)| p.starts_with(root)).max_by_key(|(root, _)| root.as_os_str().len()) else { continue };
            if let Some(src) = Source::read(&p, root, ws, ov, true) {
                remaining -= src.doc.text.len();
                self.clients.insert(p, src);
            }
        }
        expansions::refresh(self, roots);
    }

    pub(super) fn supplement_members(&self, msg: &Value, result: &mut Value) {
        if self.sources.is_empty() {
            return;
        }
        let method = msg["method"].as_str().unwrap_or_default();
        if !matches!(method, "textDocument/definition" | "textDocument/declaration" | "textDocument/hover" | "textDocument/completion" | "textDocument/references") {
            return;
        }
        let Some(uri) = msg["params"]["textDocument"]["uri"].as_str() else { return };
        let path = ridx_format::canonicalize_best_effort(Path::new(&uri_to_path(uri)));
        let Some(src) = self.sources.get(&path).or_else(|| self.clients.get(&path)) else { return };
        let Some(at) = src.offset(msg) else { return };
        let selected = src.api.accesses.iter().find(|a| a.range.contains(&at) || at == a.range.end);
        if method == "textDocument/completion" {
            if let Some(a) = selected.filter(|a| a.kind != Kind::Struct) {
                self.complete_members(src, a, at, result);
            }
            return;
        }
        let Some((target_path, target, decl)) = unique(self.providers().filter(|(_, target)| std::ptr::eq(src, *target) || selected.is_some()).flat_map(|(p, target)| {
            target
                .api
                .declarations
                .iter()
                .filter(move |d| {
                    (std::ptr::eq(src, target) && d.span.contains(&at) && target.doc.text.get(d.span.clone()) == Some(d.name.as_str()))
                        || selected.is_some_and(|a| src.matches_use(target, d, a))
                })
                .map(move |d| (p, target, d))
        })) else {
            return;
        };
        let loc = location(target_path, target, decl.span.start, decl.span.end);
        match method {
            "textDocument/definition" | "textDocument/declaration" => *result = loc,
            "textDocument/hover" if decl.kind == Kind::Field => {
                let range = selected.map_or_else(|| loc["range"].clone(), |a| src.range(a.range.start, a.range.end));
                *result = json!({"contents":{"kind":"markdown","value":format!("```rust\n{}\n```",target.api.detail(decl,selected))},"range":range});
            }
            "textDocument/references" if decl.kind != Kind::Struct => {
                let mut refs = result.as_array().cloned().unwrap_or_default();
                for (p, file) in self.sources.iter().chain(&self.clients) {
                    for a in file.api.accesses.iter().filter(|a| file.matches_use(target, decl, a)) {
                        let l = location(p, file, a.range.start, a.range.end);
                        if !refs.contains(&l) {
                            refs.push(l);
                        }
                    }
                }
                if msg["params"]["context"]["includeDeclaration"] == true && !refs.contains(&loc) {
                    refs.push(loc);
                }
                *result = Value::Array(refs);
            }
            _ => {}
        }
    }

    fn complete_members(&self, src: &Source, a: &Access, at: usize, result: &mut Value) {
        let Some((target, owner)) = unique(self.providers().filter_map(|(_, s)| src.owner_name(s, &a.ty).map(|name| (s, name)))) else { return };
        let Some(prefix) = src.doc.text.get(a.range.start..at) else { return };
        if result.is_null() {
            *result = json!([]);
        }
        let Some(items) = (if result.is_array() { result.as_array_mut() } else { result.get_mut("items").and_then(Value::as_array_mut) }) else { return };
        // A single macro edit can replace several types. Never infer a pairing
        // by order. Remove only names from the old owner or a vanished type.
        let current: BTreeSet<_> = target.api.declarations.iter().filter(|d| d.kind == Kind::Struct).map(|d| d.name.as_str()).collect();
        let added = !target.previous.iter().any(|d| d.kind == Kind::Struct && d.name == owner);
        let gone: BTreeSet<_> = target.previous.iter().filter(|d| d.kind == Kind::Struct && !current.contains(d.name.as_str())).map(|d| d.name.as_str()).collect();
        let visible = |d: &Decl| d.owner == owner && d.kind != Kind::Struct && src.visible(target, d);
        items.retain(|item| {
            let label = item["label"].as_str().unwrap_or_default();
            let member = |d: &Decl| same_label(d, label) && matches!((d.kind, item["kind"].as_u64()), (Kind::Method, Some(2)) | (Kind::Field, Some(5)));
            !target.previous.iter().any(|d| (d.owner == owner || added && gone.contains(d.owner.as_str())) && member(d))
                || target.api.declarations.iter().any(|d| visible(d) && member(d))
        });
        for d in target.api.declarations.iter().filter(|d| visible(d) && d.name.starts_with(prefix)) {
            if !items.iter().any(|item| item["label"].as_str().is_some_and(|label| same_label(d, label))) {
                let kind = if d.kind == Kind::Field { 5 } else { 2 };
                items.push(json!({"label":d.name,"kind":kind,"detail":target.api.detail(d,Some(a))}));
            }
        }
    }
}
