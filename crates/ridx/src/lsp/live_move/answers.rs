/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Every answer for a moved declaration is projected from the same set of locations.
use super::*;
use crate::lsp::{
    error::{LspError, LspResult, CONTENT_MODIFIED},
    protocol::{lsp_completion_kind, lsp_symbol_kind, PositionConverter},
    MultiRootWorkspace,
};
use ridx_format::raw_names;
use ridx_syntax::sema_fn::norm_ident;

pub(crate) fn handles(method: &str) -> bool {
    matches!(
        method,
        "textDocument/definition"
            | "textDocument/declaration"
            | "textDocument/typeDefinition"
            | "textDocument/implementation"
            | "ridx/safeDelete"
            | "textDocument/hover"
            | "textDocument/references"
            | "textDocument/documentHighlight"
            | "textDocument/rename"
            | "textDocument/prepareRename"
            | "workspace/symbol"
            | "textDocument/completion"
    )
}

fn uri(path: &Path) -> String {
    path_to_uri(&path.to_string_lossy())
}

/// The key `sources` and `hits` keep the document under: its canonical path. A client names it otherwise when the
/// workspace was opened through a link, and always on Windows (`C:\a.rs` for `\\?\C:\a.rs`): no moved item was found.
fn source_key(uri: &str) -> PathBuf {
    ridx_format::canonicalize_cached(Path::new(&uri_to_path(uri)))
}

impl Moves {
    /// Only this position has a live answer. Diagnostics and edits still need the index.
    pub fn live_definition(&self, msg: &Value) -> Option<Value> {
        let (m, _, _) = self.selected(msg)?;
        Some(self.location(m))
    }

    fn selected(&self, msg: &Value) -> Option<(&Moved, &Source, &Hit)> {
        if self.items.is_empty() || msg["params"].get("minVersion").is_some() {
            return None;
        }
        let path = source_key(msg["params"]["textDocument"]["uri"].as_str()?);
        let file = self.sources.get(&path)?;
        let at = file.offset(msg)?;
        let mut matches = self.items.iter().filter_map(|m| {
            let hit = m.hits.get(&path)?.iter().find(|h| h.start <= at && at <= h.end)?;
            Some((m, file, hit))
        });
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }

    pub fn answers(&self, msg: &Value) -> bool {
        let method = msg["method"].as_str().unwrap_or_default();
        if !handles(method) || matches!(method, "workspace/symbol" | "textDocument/completion") {
            return false;
        }
        let Some((m, _, _)) = self.selected(msg) else { return false };
        !(method == "textDocument/typeDefinition" && m.item.kind == DefKind::Fn)
    }

    fn location(&self, m: &Moved) -> Value {
        json!({"uri":uri(&m.to),"range":self.sources[&m.to].range(m.item.start,m.item.end)})
    }

    pub fn answer(&self, msg: &Value, mr: &MultiRootWorkspace, conv: &mut PositionConverter) -> LspResult<Value> {
        let Some((m, file, hit)) = self.selected(msg) else { return Ok(Value::Null) };
        let method = msg["method"].as_str().unwrap_or_default();
        match method {
            "textDocument/rename" | "textDocument/prepareRename" | "ridx/safeDelete" => {
                Err(LspError::new(CONTENT_MODIFIED, "The declaration moved. Retry the edit once the index covers the new files."))
            }
            "textDocument/hover" => Ok(json!({"contents":{"kind":"markdown","value":format!("```rust\n{}\n```",m.item.signature)},"range":file.range(hit.start,hit.end)})),
            "textDocument/references" | "textDocument/documentHighlight" | "textDocument/implementation" => {
                let highlight = method == "textDocument/documentHighlight";
                let implementation = method == "textDocument/implementation";
                let include = msg["params"]["context"]["includeDeclaration"] != false;
                let mut refs = vec![];
                for (path, hits) in &m.hits {
                    let src = &self.sources[path];
                    if highlight && !std::ptr::eq(src, file) {
                        continue;
                    }
                    for h in hits {
                        if (implementation && !h.implementation) || (!include && h.declaration) {
                            continue;
                        }
                        let range = src.range(h.start, h.end);
                        refs.push(if highlight { json!({"range":range,"kind":if h.declaration {3}else{2}}) } else { json!({"uri":uri(path),"range":range}) });
                    }
                }
                if !highlight {
                    if let Some(ws) = mr.find_workspace_for_path(&m.from) {
                        self.unchanged_refs(m, ws, implementation, conv, &mut refs);
                    }
                }
                Ok(Value::Array(refs))
            }
            _ => Ok(self.location(m)),
        }
    }

    fn unchanged_refs(&self, m: &Moved, ws: &WorkspaceIndex, implementation: bool, conv: &mut PositionConverter, out: &mut Vec<Value>) {
        let Some(def) = ws.find_definition_at(&m.from.to_string_lossy(), m.original.0, m.original.1) else { return };
        if norm_ident(def.name) != m.item.name || def.kind != m.item.kind {
            return;
        }
        let refs = if implementation { ws.find_implementations(&def, &m.from) } else { ws.find_references_for_unit(def.path, def.unit_key) };
        for r in refs {
            let p = r.resolved_path();
            if self.sources.contains_key(&p) || r.is_macro_expansion {
                continue;
            }
            let Some(file) = p.to_str() else { continue };
            let pos = |l: u32, c: u32, conv: &mut PositionConverter| json!({"line":l.saturating_sub(1),"character":conv.char_col_to_utf16_col(file,l,c)});
            let span = r.span;
            out.push(json!({"uri":path_to_uri(file),"range":{"start":pos(span.start_line(),span.start_col(),conv),"end":pos(span.end_line(),span.end_col(),conv)}}));
        }
    }

    pub fn supplement(&self, msg: &Value, result: &mut Value) {
        if msg["params"].get("minVersion").is_some() {
            return;
        }
        self.supplement_members(msg, result);
        if self.items.is_empty() {
            return;
        }
        match msg["method"].as_str() {
            Some("workspace/symbol") => {
                let Some(list) = result.as_array_mut() else { return };
                let q = raw_names::plain(msg["params"]["query"].as_str().unwrap_or_default()).to_lowercase();
                for m in &self.items {
                    let old = uri(&m.from);
                    let removed = list.len();
                    let is_it = |v: &Value| v["name"].as_str().map(norm_ident) == Some(&m.item.name) && v["location"]["range"]["start"]["line"] == m.original.0 - 1;
                    list.retain(|v| !(v["location"]["uri"] == old && is_it(v)));
                    if list.len() < 128 && (list.len() < removed || m.item.name.to_lowercase().contains(&q)) {
                        let dest = &self.sources[&m.to];
                        let spelled = raw_names::of_bare;
                        list.push(json!({"name":spelled(&m.item.name),"kind":lsp_symbol_kind(m.item.kind),"location":self.location(m),
                            "containerName":spelled(dest.module.last().unwrap_or(&m.krate)),"containerPath":spelled(&dest.module.join("::"))}));
                    }
                }
            }
            Some("textDocument/completion") => self.completions(msg, result),
            _ => {}
        }
    }

    fn completions(&self, msg: &Value, result: &mut Value) {
        let Some(u) = msg["params"]["textDocument"]["uri"].as_str() else { return };
        let path = source_key(u);
        let Some(src) = self.sources.get(&path) else { return };
        let Some(at) = src.offset(msg) else { return };
        let before = &src.doc.text[..at];
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        let prefix = before.rsplit(|c| !ident(c)).next().unwrap_or_default();
        let start = at - prefix.len();
        let left = &before[..if raw_names::is_raw_at(before, start) { start - "r#".len() } else { start }];
        if left.ends_with('.') || src.doc.is_opaque(at) {
            return;
        }
        let qualifier = left.strip_suffix("::").map(|path| raw_names::path_before(path, path.len()).unwrap_or_default());
        let list = if result.is_array() { result.as_array_mut() } else { result.get_mut("items").and_then(Value::as_array_mut) };
        let Some(list) = list else { return };
        for m in &self.items {
            let dest = &self.sources[&m.to];
            if src.root != dest.root || !m.item.name.starts_with(prefix) {
                continue;
            }
            let visible = qualifier.map_or_else(|| path == m.to || src.imports_item(dest, &m.item, &m.krate), |q| src.binds(q, dest, &m.krate));
            let kind = lsp_completion_kind(m.item.kind);
            if visible || qualifier.is_some_and(|q| src.binds(q, &self.sources[&m.from], &m.krate)) {
                list.retain(|v| v["label"].as_str().map(norm_ident) != Some(&m.item.name) || v["kind"] != kind);
            }
            if visible {
                list.push(json!({"label":raw_names::of_bare(&m.item.name),"kind":kind,"detail":m.item.signature,
                    "data":{"ridxDecl":{"file":m.to,"line":m.item.position.0}}}));
            }
        }
    }
}
