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
use ridx_format::raw_names::of_bare;
use ridx_syntax::sema_fn::norm_ident;

fn location(path: &Path, src: &Source, start: usize, end: usize) -> Value {
    json!({"uri":path_to_uri(&path.to_string_lossy()),"range":src.range(start,end)})
}

pub(super) fn unique<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let found = items.next()?;
    items.next().is_none().then_some(found)
}

fn same_label(d: &Decl, label: &str) -> bool {
    let label = norm_ident(label);
    d.name == label || d.via_trait.as_deref().is_some_and(|tr| label.strip_prefix(&d.name).and_then(|s| s.strip_prefix("(as ")).and_then(|s| s.strip_suffix(')')) == Some(tr))
}

impl Source {
    pub(super) fn visible(&self, target: &Source, d: &Decl) -> bool {
        if std::ptr::eq(self, target) {
            return true;
        }
        d.public
            && d.via_trait.as_ref().is_none_or(|tr| {
                self.routes.iter().any(|i| {
                    let l = &i.leaf;
                    if l.glob {
                        self.points_to(&l.path, target)
                    } else {
                        l.path.rsplit_once("::").is_some_and(|(p, n)| n == tr && self.points_to(p, target))
                    }
                })
            })
    }
}

impl Moves {
    fn matches_use(&self, src: &Source, target: &Source, decl: &Decl, a: &Access) -> bool {
        a.kind == decl.kind
            && (decl.kind == Kind::Struct || norm_ident(&src.doc.text[a.range.clone()]) == decl.name)
            && self.owner(src, a).is_some_and(|(s, name)| std::ptr::eq(s, target) && name == decl.owner)
            && src.visible(target, decl)
    }
}

impl Moves {
    fn providers(&self, changed_client: bool) -> impl Iterator<Item = (&PathBuf, &Source)> {
        self.sources.iter().chain(self.clients.iter().filter(move |(_, src)| changed_client || src.api.overlaid))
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
        let resolved = selected.and_then(|a| self.owner(src, a));
        let Some((target_path, target, decl)) = unique(
            self.providers(self.sources.contains_key(&path)).filter(|(_, target)| std::ptr::eq(src, *target) || resolved.is_some_and(|(s, _)| std::ptr::eq(*target, s))).flat_map(
                |(p, target)| {
                    target
                        .api
                        .declarations
                        .iter()
                        .filter(move |d| {
                            (std::ptr::eq(src, target) && d.span.contains(&at) && target.doc.text.get(d.span.clone()).map(norm_ident) == Some(d.name.as_str()))
                                || resolved.is_some_and(|(s, name)| std::ptr::eq(s, target) && name == d.owner)
                                    && selected.is_some_and(|a| {
                                        a.kind == d.kind && (d.kind == Kind::Struct || norm_ident(&src.doc.text[a.range.clone()]) == d.name) && src.visible(target, d)
                                    })
                        })
                        .map(move |d| (p, target, d))
                },
            ),
        ) else {
            return;
        };
        let loc = location(target_path, target, decl.span.start, decl.span.end);
        match method {
            // The trait declares what an `impl` of it defines: that place is not in this one's text.
            "textDocument/declaration" if decl.via_trait.is_some() && !result.is_null() => {}
            "textDocument/definition" | "textDocument/declaration" => *result = loc,
            "textDocument/hover" if decl.kind == Kind::Field => {
                let detail = target.api.detail(decl, selected);
                // What the index knows of this very field says more: its docs, its struct.
                let known = result["contents"]["value"].as_str().unwrap_or_default();
                if known.contains(&format!("::{}\n", of_bare(&decl.owner))) && known.contains(&format!("{detail}\n```")) {
                    return;
                }
                let range = selected.map_or_else(|| loc["range"].clone(), |a| src.range(a.range.start, a.range.end));
                *result = json!({"contents":{"kind":"markdown","value":format!("```rust\n{detail}\n```")},"range":range});
            }
            "textDocument/references" if decl.kind != Kind::Struct => {
                let mut refs = result.as_array().cloned().unwrap_or_default();
                for (p, file) in self.sources.iter().chain(&self.clients) {
                    for a in file.api.accesses.iter().filter(|a| self.matches_use(file, target, decl, a)) {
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
        let Some((target, owner)) = self.owner(src, a) else { return };
        if !self.providers(self.sources.values().any(|s| std::ptr::eq(s, src))).any(|(_, s)| std::ptr::eq(s, target)) {
            return;
        }
        let Some(prefix) = src.doc.text.get(a.range.start..at).map(norm_ident) else { return };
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
            if !target.indexed && matches!(item["kind"].as_u64(), Some(2 | 5)) && !label.contains("(as ") && item.get("labelDetails").is_none() {
                return target.api.declarations.iter().any(|d| visible(d) && same_label(d, label));
            }
            let member = |d: &Decl| same_label(d, label) && matches!((d.kind, item["kind"].as_u64()), (Kind::Method, Some(2)) | (Kind::Field, Some(5)));
            !target.previous.iter().any(|d| (d.owner == owner || added && gone.contains(d.owner.as_str())) && member(d))
                || target.api.declarations.iter().any(|d| visible(d) && member(d))
        });
        // `value.name(…)` calls a method: a field does not fit there.
        let fits = |d: &Decl| a.kind == Kind::Field || d.kind == Kind::Method;
        for d in target.api.declarations.iter().filter(|d| visible(d) && fits(d) && d.name.starts_with(prefix)) {
            if let Some(item) = items.iter_mut().find(|item| item["label"].as_str().is_some_and(|label| same_label(d, label))) {
                if !target.previous.iter().any(|old| old.owner == d.owner && old.kind == d.kind && old.name == d.name && old.via_trait == d.via_trait && old.detail == d.detail) {
                    item["detail"] = json!(target.api.detail(d, Some(a)));
                }
            } else {
                let kind = if d.kind == Kind::Field { 5 } else { 2 };
                items.push(json!({"label":of_bare(&d.name),"kind":kind,"detail":target.api.detail(d,Some(a))}));
            }
        }
    }
}
