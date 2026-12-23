/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Project declarative item expansions onto the invocation. Never run a proc
//! macro or build script. Nested calls share the outer file's expansion budget.
use super::generic::bare_path;
use super::surface::{conditional, module_names, Surface};
use crate::lsp::intelligence::use_tree;
use ridx_format::{raw_names, WorkspaceIndex};
use ridx_syntax::{
    name_res::{mbe_expand::map_span_range, MacroRulesDef},
    parse,
    sema_fn::norm_ident,
    NodeId, SyntaxKind as K, SyntaxTree,
};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

type Rules = HashMap<(PathBuf, String), Option<String>>;

// A producer can change while its invocations remain byte-for-byte identical.
// Invalidate just the bounded set of open clients and touched sources.
pub(super) fn refresh(moves: &mut super::Moves, roots: &[(PathBuf, WorkspaceIndex)]) {
    let mut changes = Rules::new();
    for src in moves.sources.values().filter(|s| !s.changed_rules.is_empty()) {
        let Some(dir) = src.base.parent() else { continue };
        for (name, body) in &src.changed_rules {
            let path = format!("{}::{name}", src.krate);
            changes.entry((dir.to_owned(), path)).and_modify(|v| *v = None).or_insert_with(|| body.clone());
        }
    }
    for (path, src) in moves.sources.iter_mut().chain(moves.clients.iter_mut()) {
        if !src.api.overlaid
            && (changes.is_empty() || !src.doc.text.contains('!') || !changes.keys().any(|(_, path)| path.split_once("::").is_some_and(|(dep, _)| src.externs.contains(dep))))
        {
            continue;
        }
        let Some((_, ws)) = roots.iter().find(|(root, _)| root == &src.root) else { continue };
        let tree = parse(&src.doc.text);
        let api = read_with(&tree, true, ws, &path.to_string_lossy(), &changes);
        if api.overlaid && !src.api.overlaid && src.previous.is_empty() {
            src.previous = std::mem::take(&mut src.api.declarations);
        }
        src.api = api;
    }
}

fn exported<'a>(ws: &'a WorkspaceIndex, file: &str, path: &str) -> Option<&'a str> {
    let (dep, name) = path.split_once("::")?;
    if !ws.extern_crate_names_for_file(file)?.contains(&dep) {
        return None;
    }
    let units = ws.reader_indices_for_file(file);
    let mut body = None;
    for (i, r) in ws.readers().iter().enumerate() {
        if r.crate_name() != dep || !ws.is_reader_in_dep_graph(&units, i) {
            continue;
        }
        for m in r.macro_defs_iter().filter(|m| m.is_macro_rules() && m.is_exported() && !m.is_builtin()) {
            let d = r.definitions().get(m.def_index as usize)?;
            if norm_ident(r.get_str(d.name_offset())) == name {
                if body.is_some_and(|b| b != m.body) {
                    return None;
                }
                body = Some(m.body);
            }
        }
    }
    body
}

// Bound nesting before entering the recursive macro matcher on unfinished input.
fn bounded(text: &str) -> bool {
    if text.len() > 64 * 1024 {
        return false;
    }
    let mut depth = 0usize;
    for token in ridx_syntax::lex(text) {
        match token.text(text) {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth > 64 {
            return false;
        }
    }
    depth == 0
}

struct Scope<'b> {
    definitions: HashMap<String, Option<MacroRulesDef>>,
    changes: &'b Rules,
    imports: HashMap<String, Option<String>>,
    /// The modules of the file: `config::name!` is not a macro of a crate `config` where one has this name.
    modules: BTreeSet<String>,
    budget: usize,
    calls: usize,
    depth: u32,
}

impl Scope<'_> {
    fn expand(&mut self, t: &SyntaxTree<'_>, node: NodeId, owner: Option<&str>, ws: &WorkspaceIndex, file: &str, out: &mut Surface) -> Option<()> {
        if conditional(t, node) || self.calls == 0 || self.budget == 0 || self.depth >= ridx_syntax::name_res::mbe_expand::MAX_MBE_DEPTH {
            return None;
        }
        self.calls -= 1;
        let path = t.child(node, K::Path)?;
        let name = &*bare_path(t.text(path));
        let tt = t.child(node, K::TokenTree)?;
        let text = t.text(tt);
        if !bounded(text) {
            return None;
        }
        let args = text.get(1..text.len().checked_sub(1)?)?;
        let rule = self
            .definitions
            .entry(name.to_owned())
            .or_insert_with(|| {
                let qualified = match self.imports.get(name) {
                    Some(p) => p.as_deref()?,
                    None => name,
                };
                let qualified = match qualified.strip_prefix("::") {
                    Some(from_a_crate) => from_a_crate,
                    None if qualified.split("::").next().is_some_and(|first| self.modules.contains(first)) => return None,
                    None => qualified,
                };
                let mut body = exported(ws, file, qualified)?;
                if !self.changes.is_empty() {
                    let (dep, _) = qualified.split_once("::")?;
                    let units = ws.reader_indices_for_file(file);
                    for (i, r) in ws.readers().iter().enumerate() {
                        if r.crate_name() != dep || !ws.is_reader_in_dep_graph(&units, i) {
                            continue;
                        }
                        if let Some(change) = self.changes.get(&(ws.source_root_at(i)?.to_owned(), qualified.to_owned())) {
                            out.overlaid = true;
                            body = change.as_deref()?;
                        }
                    }
                }
                bounded(body).then(|| MacroRulesDef::parse_body(body)).flatten()
            })
            .as_ref()?;
        let mut spans = Vec::new();
        let expanded = rule.expand_with_spans(args, (t.range(tt).start + 1) as u32, "crate", &mut spans)?;
        self.budget = self.budget.saturating_sub(expanded.len() + args.len());
        if self.budget == 0 {
            return None;
        }
        let prefix = owner.map(|s| format!("impl {} {{ ", raw_names::of_bare(s))).unwrap_or_default();
        let wrapped = if owner.is_some() { format!("{prefix}{expanded} }}") } else { expanded };
        let tree = parse(&wrapped);
        let mut generated = Surface::read(&tree, false);
        // Keep the invocation's lexical environment. Resolve inner spans in
        // the intermediate tree first, then project through each outer map.
        if wrapped.contains('!') {
            self.depth += 1;
            for child in tree.children(tree.root()) {
                if tree.kind(child) == K::MacroRules {
                    break;
                }
                self.expand_item(&tree, child, ws, file, &mut generated);
            }
            self.depth -= 1;
        }
        out.overlaid |= generated.overlaid;
        for mut decl in generated.declarations {
            let start = decl.span.start.checked_sub(prefix.len())?;
            let end = decl.span.end.checked_sub(prefix.len())?;
            // A literal name from the template has no corresponding argument.
            // Navigate to the invocation in that case, never a synthetic offset.
            decl.span = map_span_range(&spans, start as u32, end as u32)
                .map(|(s, e)| s as usize..e as usize)
                .filter(|r| t.src.get(r.clone()).map(norm_ident) == Some(decl.name.as_str()))
                .unwrap_or_else(|| t.range(path));
            out.declarations.push(decl);
        }
        out.parameters.extend(generated.parameters);
        Some(())
    }

    fn expand_item(&mut self, t: &SyntaxTree<'_>, node: NodeId, ws: &WorkspaceIndex, file: &str, out: &mut Surface) {
        match t.kind(node) {
            K::MacroCall => {
                self.expand(t, node, None, ws, file, out);
            }
            K::Impl if !conditional(t, node) => {
                let Some(list) = t.child(node, K::ItemList) else { return };
                let Some((owner, None)) = super::generic::impl_owner(t, node) else { return };
                for call in t.children(list).filter(|&n| t.kind(n) == K::MacroCall) {
                    self.expand(t, call, Some(owner), ws, file, out);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn read(t: &SyntaxTree<'_>, uses: bool, ws: &WorkspaceIndex, file: &str) -> Surface {
    read_with(t, uses, ws, file, &Rules::new())
}

fn read_with(t: &SyntaxTree<'_>, uses: bool, ws: &WorkspaceIndex, file: &str, changes: &Rules) -> Surface {
    let mut result = Surface::read(t, uses);
    if !t.src.contains('!') {
        return result;
    }
    let mut scope = Scope { definitions: HashMap::new(), imports: HashMap::new(), modules: module_names(t), changes, budget: 512 * 1024, calls: 128, depth: 0 };
    for node in t.children(t.root()).filter(|&n| t.kind(n) == K::Use && !conditional(t, n)) {
        let text = t.text(node);
        let Some((_, tree)) = text.split_once("use") else { continue };
        for leaf in use_tree::bare_leaves(tree.trim_end_matches(';')) {
            if let Some(alias) = leaf.name {
                scope.imports.entry(alias).and_modify(|p| *p = None).or_insert(Some(leaf.path));
            }
        }
    }
    for node in t.children(t.root()) {
        match t.kind(node) {
            K::MacroRules => {
                let Some(name) = t.child(node, K::Name) else { continue };
                let body = t.child(node, K::TokenTree).map(|b| t.text(b)).filter(|b| !conditional(t, node) && bounded(b));
                if let Some(raw) = body.filter(|_| t.children(node).any(|a| t.kind(a) == K::Attr && t.tokens_of(a).iter().any(|tok| tok.text(t.src) == "macro_export"))) {
                    result.exports.insert(norm_ident(t.text(name)).into(), raw.into());
                }
                let rule = body.and_then(MacroRulesDef::parse_body);
                scope.definitions.insert(norm_ident(t.text(name)).to_owned(), rule);
            }
            _ => scope.expand_item(t, node, ws, file, &mut result),
        }
    }
    result
}
