/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Module file rename, and LSP `WorkspaceEdit` serialization.

use super::ident::ident_places;
use crate::lsp::protocol::{path_to_uri, uri_to_path};
use crate::overlay::OverlayManager;
use ridx_format::raw_names::of_token;
use ridx_format::rename_cache::RenameWorkspaceCache;
use ridx_format::rename_parse::ParsedUnindexedTarget;
use ridx_syntax::{NodeId, SyntaxKind as K, SyntaxTree, Token, TokenKind as T};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

/// The files a rename of the module declared by `mod target_name;` on line `decl_line_1based` of `decl_file` moves, as
/// (old, new) URIs in the order to apply them: its file `target_name.rs` and, beside it, the directory `target_name/`
/// holding its submodules; or the directory alone for a `target_name/mod.rs`. As rust-analyzer moves them: moving the
/// file alone left `foo/inner.rs` where `mod inner;` of the renamed `bar.rs` no longer looks (issue #40). A name taken
/// on disk refuses the rename rather than overwrite it or move half of the module. The file of `mod r#type;` is `type.rs`.
/// `mod target_name { mod inner; }` has no file, and the directory with those of its submodules.
pub fn detect_module_file_rename(decl_file: &str, decl_lines: &[&str], decl_line_1based: u32, target_name: &str, new_name: &str) -> Result<Vec<(String, String)>, String> {
    let idx = decl_line_1based.saturating_sub(1) as usize;
    let Some(line) = decl_lines.get(idx) else { return Ok(Vec::new()) };
    let code = line.split("//").next().unwrap_or(line);
    let behind = |place: &std::ops::Range<usize>| code[place.end..].trim_start().chars().next();
    let declared = ident_places(code, target_name).find(|place| code[..place.start].trim_end().ends_with("mod") && matches!(behind(place), Some(';' | '{')));
    let Some(declared) = declared else { return Ok(Vec::new()) };
    let is_inline = behind(&declared) == Some('{');
    if !is_inline && !code.trim_end().ends_with(';') {
        return Ok(Vec::new());
    }
    let [target_name, new_name] = [target_name, new_name].map(|name| name.strip_prefix("r#").unwrap_or(name));
    // The module's own `#[path]` keeps its file where it is: on its line, or on the attribute lines right above it (not
    // an inline module's further up: ocr review of 32e0e526).
    let own_attrs = decl_lines[..idx]
        .iter()
        .rev()
        .take_while(|l| {
            let t = l.trim_start();
            t.starts_with("#[") || t.starts_with("//")
        })
        .any(|l| l.contains("#[path"));
    if own_attrs || code.contains("#[path") || new_name == target_name {
        return Ok(Vec::new());
    }
    let decl_p = Path::new(decl_file);
    let Some(parent) = decl_p.parent() else { return Ok(Vec::new()) };
    let stem = decl_p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    // Where the module's file lies: beside a crate root (by any name, `src/bin/server.rs`: as Cargo has the targets) or
    // a `mod.rs`, else in the declaring file's own directory; then below each inline module around the declaration
    // (`mod outer { mod foo; }` is `outer/foo.rs`): ocr review of ca7f5901.
    let crate_root = match super::cargo_meta::target_roots(decl_p) {
        Some(roots) => roots.iter().any(|r| ridx_format::canonicalize_best_effort(r) == ridx_format::canonicalize_best_effort(decl_p)),
        // Without Cargo's answer (offline), the targets it finds by itself (ocr review of 32e0e526).
        None => auto_target_root(decl_p).unwrap_or(matches!(stem, "lib" | "main")),
    };
    let mut dir = if crate_root || stem == "mod" { parent.to_path_buf() } else { parent.join(stem) };
    let Some(inline) = enclosing_inline_modules(decl_lines, idx, declared.start) else {
        // A text-only rename would leave the file where the new name is not looked for (ocr review of 32e0e526).
        return Err(format!("Cannot rename module `{target_name}`: an inline module around it has a `#[path]`, so where its file lies is not known"));
    };
    for m in inline {
        dir.push(m);
    }
    let (file, folder) = (dir.join(format!("{target_name}.rs")), dir.join(target_name));
    let (new_file, new_folder) = (dir.join(format!("{new_name}.rs")), dir.join(new_name));
    let uri = |p: &Path| path_to_uri(&p.to_string_lossy());
    let mut moves = Vec::new();
    if is_inline {
        // Without a module that has a file the folder of that name is of another target.
        moves.extend((folder.is_dir() && has_files(decl_lines, idx, declared.start)).then_some((&folder, &new_folder)));
    } else if file.is_file() {
        moves.push((&file, &new_file));
        if folder.is_dir() {
            moves.push((&folder, &new_folder));
        }
    } else if folder.join("mod.rs").is_file() {
        moves.push((&folder, &new_folder));
    }
    // The new name taken in either layout (`bar.rs`, or `bar/mod.rs` beside a file-only `foo.rs`) leaves two files for
    // one module.
    let taken = [&new_file, &new_folder].into_iter().find(|p| p.exists() && (!moves.is_empty()));
    if let Some(taken) = taken {
        return Err(format!("Cannot rename module `{target_name}` to `{new_name}`: {} already exists", taken.display()));
    }
    Ok(moves.into_iter().map(|(old, new)| (uri(old), uri(new))).collect())
}

/// Whether the module that byte `in_line` of line `idx` of `lines` declares with braces has some with files in it: `mod outer { mod foo; }`.
fn has_files(lines: &[&str], idx: usize, in_line: usize) -> bool {
    let text = lines.join("\n");
    let at = lines[..idx].iter().map(|l| l.len() + 1).sum::<usize>() + in_line;
    let tree = ridx_syntax::parse(&text);
    let Some(own) = tree.ancestors(tree.covering(at)).find(|&n| tree.kind(n) == K::Module) else { return false };
    let mut parts = tree.descendants(own);
    parts.any(|n| match tree.kind(n) {
        K::Module => tree.child(n, K::ItemList).is_none(),
        // `cfg_unix! { mod foo; }`, or `more!();` with a `mod foo;` in the macro.
        K::MacroCall => {
            let path = tree.child(n, K::Path).map_or("", |path| tree.text(path));
            let (around, name) = path.rsplit_once("::").unwrap_or(("", path));
            names_file(&tree, n) || makes_file(&tree, name.trim(), around.is_empty().then_some(tree.range(n).start), &mut Vec::new())
        }
        _ => false,
    })
}

/// The tokens of `node` without those between them, and without the `$` of `mod $name;`.
fn tokens_of<'t>(tree: &'t SyntaxTree<'_>, node: NodeId) -> Vec<&'t Token> {
    tree.tokens_of(node).iter().filter(|token| !token.is_trivia() && token.kind != T::Dollar).collect()
}

/// Whether there is a `mod foo;` in `node`, one of a macro.
fn names_file(tree: &SyntaxTree<'_>, node: NodeId) -> bool {
    tokens_of(tree, node).windows(3).any(|of| of[0].kind == T::Mod && of[2].kind == T::Semi)
}

/// Whether the macro that `name` stands for at the byte `at` makes a `mod foo;`, or calls one that does. `None`: it is named by a path, as an exported
/// one can be everywhere. `seen`: the names that were looked at.
fn makes_file<'t>(tree: &SyntaxTree<'t>, name: &'t str, at: Option<usize>, seen: &mut Vec<&'t str>) -> bool {
    if seen.contains(&name) {
        return false;
    }
    seen.push(name);
    // The last one in front, in a module or a block around the call.
    let is_seen = |rules| at.is_none_or(|at| tree.range(rules).start < at && tree.parent(rules).is_none_or(|scope| tree.range(scope).contains(&at)));
    let is_it = |rules| tree.child(rules, K::Name).is_some_and(|own| tree.text(own) == name) && is_seen(rules);
    let Some(rules) = tree.descendants(tree.root()).filter(|&rules| tree.kind(rules) == K::MacroRules && is_it(rules)).last() else { return false };
    let tokens = tokens_of(tree, rules);
    let mut calls = tokens.windows(2).filter(|two| two[0].kind == T::Ident && two[1].kind == T::Bang).map(|two| two[0].text(tree.src));
    names_file(tree, rules) || calls.any(|name| makes_file(tree, name, at, seen))
}

/// The inline modules (`mod outer { … }`) around the declaration at byte `in_line` of line `idx` of `lines`, outermost
/// first; `None` when one of them has a `#[path]`, which puts its submodules elsewhere. At the declaration itself:
/// `mod outer { mod foo;` has the line start outside `outer` (ocr review of 32e0e526).
fn enclosing_inline_modules(lines: &[&str], idx: usize, in_line: usize) -> Option<Vec<String>> {
    let text = lines.join("\n");
    let at = lines[..idx].iter().map(|l| l.len() + 1).sum::<usize>() + in_line;
    let tree = ridx_syntax::parse(&text);
    let mut out = Vec::new();
    for m in tree.ancestors(tree.covering(at)).filter(|&n| tree.kind(n) == K::Module && tree.child(n, K::ItemList).is_some_and(|l| tree.range(l).contains(&at))) {
        if tree.children(m).any(|c| tree.kind(c) == K::Attr && tree.text(c).contains("path")) {
            return None;
        }
        out.push(tree.child(m, K::Name).map(|n| ridx_syntax::sema_fn::norm_ident(tree.text(n)).to_string())?);
    }
    out.reverse();
    Some(out)
}

/// The rename's `WorkspaceEdit`: the text edits, then the module's file moves (`mod_file_rename`, applied in order
/// after the edits, which name the files where they still are).
pub fn build_workspace_edit_json(changes_map: HashMap<String, Vec<Value>>, mod_file_rename: Vec<(String, String)>, overlay_mgr: &OverlayManager) -> Value {
    let has_versioned_overlay = changes_map.keys().any(|u| overlay_mgr.get(&uri_to_path(u)).is_some_and(|ov| ov.version > 1));
    if mod_file_rename.is_empty() && !has_versioned_overlay {
        return json!({ "changes": changes_map });
    }
    let mut sorted_uris: Vec<&String> = changes_map.keys().collect();
    sorted_uris.sort();
    let mut doc_changes = Vec::with_capacity(sorted_uris.len() + mod_file_rename.len());
    for doc_uri in sorted_uris {
        let edits = &changes_map[doc_uri];
        let doc_path = uri_to_path(doc_uri);
        let version = overlay_mgr.get(&doc_path).and_then(|ov| ov.client_version()).map_or(Value::Null, Value::from);
        doc_changes.push(json!({ "textDocument": { "uri": doc_uri, "version": version }, "edits": edits }));
    }
    if !mod_file_rename.is_empty() {
        for (old_uri, new_uri) in mod_file_rename {
            doc_changes.push(json!({ "kind": "rename", "oldUri": old_uri, "newUri": new_uri }));
        }
        return json!({ "documentChanges": doc_changes });
    }
    json!({ "changes": changes_map, "documentChanges": doc_changes })
}

pub(super) fn extract_impl_header_owners(lines: &[&str]) -> Vec<Option<(String, bool)>> {
    let mut out = vec![None; lines.len()];
    let (mut depth, mut pending): (i32, Option<(String, bool)>) = (0, None);
    let mut stack: Vec<(i32, (String, bool))> = Vec::new();
    for (idx, &raw) in lines.iter().enumerate() {
        let ln = raw.split("//").next().unwrap_or(raw);
        let t = ln.trim_start();
        if depth == 0 && (t.starts_with("impl ") || t.starts_with("impl<") || t.starts_with("unsafe impl ") || t.starts_with("unsafe impl<")) {
            let mut hdr = String::new();
            for &h_ln in &lines[idx..(idx + 6).min(lines.len())] {
                let hc = h_ln.split("//").next().unwrap_or(h_ln);
                if let Some(b) = hc.find('{') {
                    hdr.push_str(&hc[..b]);
                    break;
                }
                hdr.push_str(hc);
                hdr.push(' ');
            }
            let body = hdr.trim_start().strip_prefix("unsafe").unwrap_or(&hdr).trim_start().strip_prefix("impl").unwrap_or("").trim_start();
            let after_gen = if body.starts_with('<') {
                let (mut gd, mut end_g) = (0i32, 0usize);
                for (bi, ch) in body.char_indices() {
                    gd += i32::from(ch == '<') - i32::from(ch == '>');
                    if gd == 0 {
                        end_g = bi + 1;
                        break;
                    }
                }
                body[end_g..].trim_start()
            } else {
                body
            };
            let head = after_gen.split(" where ").next().unwrap_or(after_gen);
            let (raw_owner, is_tr) = match head.split_once(" for ") {
                Some((tr, _)) => (tr.trim(), true),
                None => (head.trim(), false),
            };
            let clean = raw_owner.split('<').next().unwrap_or(raw_owner).trim().trim_start_matches('&').trim_start_matches("mut ").trim();
            let short = of_token(clean.rsplit("::").next().unwrap_or(clean).trim());
            if !short.is_empty() {
                pending = Some((short.to_string(), is_tr));
            }
        }
        for b in ln.bytes() {
            if b == b'{' {
                depth += 1;
                if let Some(own) = pending.take() {
                    stack.push((depth, own));
                }
            } else if b == b'}' {
                while stack.last().is_some_and(|(d, _)| *d == depth) {
                    stack.pop();
                }
                depth = (depth - 1).max(0);
            }
        }
        out[idx] = stack.last().map(|(_, own)| own.clone());
    }
    out
}

pub(super) fn has_call_syntax(text: &str, prefix: &str, fn_name: &str) -> bool {
    text.contains(&format!("{prefix}{fn_name}(")) || text.contains(&format!("{prefix}{fn_name}::<"))
}

pub(super) fn has_qual_in_code(cache: &RenameWorkspaceCache, ut: &ParsedUnindexedTarget, target_crate: &str, needle: &str) -> bool {
    let text = ut.plain_content();
    if !text.contains(needle) {
        return false;
    }
    ut.dep_crates.iter().filter(|dc| cache.cargo_targets.crate_can_reexport(dc, target_crate)).any(|dc| {
        let pfx = format!("{dc}::");
        text.lines().map(str::trim_start).any(|t| !t.starts_with("use ") && !t.starts_with("pub use ") && t.contains(&pfx) && t.contains(needle))
    })
}

/// Whether `file` is a crate root Cargo finds by itself in its package: `src/lib.rs`, `src/main.rs`, `src/bin/*.rs`,
/// `build.rs`, an example, test or bench (each also as `<name>/main.rs`); `None` outside a package.
fn auto_target_root(file: &Path) -> Option<bool> {
    let pkg = file.ancestors().skip(1).find(|d| d.join("Cargo.toml").is_file())?;
    let rel = file.strip_prefix(pkg).ok()?;
    let parts: Vec<&str> = rel.iter().filter_map(|c| c.to_str()).collect();
    Some(match parts.as_slice() {
        ["src", "lib.rs" | "main.rs"] | ["build.rs"] => true,
        ["src", "bin", f] | ["examples" | "tests" | "benches", f] => f.ends_with(".rs"),
        ["src", "bin", _, "main.rs"] | ["examples" | "tests" | "benches", _, "main.rs"] => true,
        _ => false,
    })
}
