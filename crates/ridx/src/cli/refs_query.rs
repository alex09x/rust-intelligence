/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Implementation of the 'refs' subcommand.

use super::resolve::*;
use colored::*;
use ridx_format::{DefKind, WorkspaceIndex, WorkspaceReference, WorkspaceSymbol};
use std::time::Instant;

/// One reference of a `refs --json` answer: its crate, resolved file, span, kind, whether it
/// writes the target, and whether the compiler saw it inside a macro expansion.
pub(crate) fn reference_json(r: &WorkspaceReference) -> serde_json::Value {
    serde_json::json!({
        "crate": r.crate_name,
        "file": r.resolved_path().display().to_string(),
        "start_line": r.span.start_line(),
        "start_col": r.span.start_col(),
        "end_line": r.span.end_line(),
        "end_col": r.span.end_col(),
        "kind": format!("{:?}", r.kind),
        "is_write": r.is_write,
        "is_macro_expansion": r.is_macro_expansion,
    })
}

// The index spells inherent and trait impls as Type::<T>::f and <Type<T> as Trait>::f.
// Compare the owner at segment boundaries so Writer never matches CounterWriter.
fn method_owner(path: &str) -> Option<&str> {
    let (owner, _) = path.rsplit_once("::")?;
    let ty = if let Some(qualified) = owner.strip_prefix('<') { qualified.strip_suffix('>')?.split_once(" as ")?.0 } else { owner };
    Some(ty.split_once('<').map_or(ty, |(base, _)| base.trim_end_matches("::")))
}

pub(crate) fn refs_by_path<'a>(ws: &'a WorkspaceIndex, target: &str) -> Result<Vec<WorkspaceReference<'a>>, Vec<String>> {
    let Some((owner, name)) = target.rsplit_once("::") else { return Ok(ws.find_references(target)) };
    // Keep explicit paths intact. An exact field, however, can hide a method of the same name.
    if owner.is_empty() || name.is_empty() || owner.contains('<') || ws.find_definition_by_path(target).is_some_and(|d| d.kind != DefKind::Field) {
        return Ok(ws.find_references(target));
    }
    let mut matches = Vec::new();
    let mut best = 0;
    for sym in ws.search_symbol_names(name) {
        if sym.kind != DefKind::AssocFn || sym.name != name {
            continue;
        }
        let Some(ty) = method_owner(sym.path) else { continue };
        let rank = if ty == owner || owner.strip_prefix(sym.crate_name).and_then(|s| s.strip_prefix("::")) == Some(ty) {
            2
        } else if ty.strip_suffix(owner).is_some_and(|prefix| prefix.ends_with("::")) {
            1
        } else {
            continue;
        };
        if rank > best {
            matches.clear();
            best = rank;
        }
        if rank == best {
            matches.push(sym);
        }
    }
    match matches.as_slice() {
        [] => Ok(ws.find_references(target)),
        [sym] => {
            let file = sym.resolved_path();
            if let Some(loc) = ws.find_references_at(&file.to_string_lossy(), sym.span.start_line(), sym.span.start_col()).filter(|loc| loc.target_path == sym.path) {
                return Ok(loc.references);
            }
            Ok(ws.find_references_for_unit(sym.path, sym.unit_key))
        }
        _ => Err(matches.iter().map(method_location).collect()),
    }
}

fn method_location(sym: &WorkspaceSymbol<'_>) -> String {
    format!("{}:{}:{}", sym.resolved_path().display(), sym.span.start_line(), sym.span.start_col())
}

pub fn cmd_refs(arg1: String, arg2: Option<String>, json: bool) {
    let (ws, target) = resolve_index_and_target(arg1, arg2);
    let start = Instant::now();

    if let Some((file, line, col)) = parse_location(&target) {
        let loc_refs = ws.find_references_at(file, line, col);
        let elapsed = start.elapsed();

        if json {
            let out = match loc_refs {
                Some(lr) => serde_json::json!({
                    "target_symbol": lr.target_symbol,
                    "target_kind": format!("{:?}", lr.target_kind),
                    "target_path": lr.target_path,
                    "target_file": lr.target_resolved_path().display().to_string(),
                    "target_line": lr.target_line,
                    "target_col": lr.target_col,
                    "references_count": lr.references.len(),
                    "latency_us": elapsed.as_micros(),
                    "references": lr.references.iter().map(reference_json).collect::<Vec<_>>()
                }),
                None => serde_json::json!({
                    "target_symbol": null,
                    "references_count": 0,
                    "latency_us": elapsed.as_micros(),
                    "references": [],
                }),
            };
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
            return;
        }

        match loc_refs {
            Some(lr) => {
                println!(
                    "{} Symbol {} ({:?}) at {}:{}:{} — {} reference(s) [{:.1} µs]:",
                    "Found:".green().bold(),
                    lr.target_symbol.cyan().bold(),
                    lr.target_kind,
                    lr.target_resolved_path().display(),
                    lr.target_line,
                    lr.target_col,
                    lr.references.len(),
                    elapsed.as_micros()
                );

                for (i, r) in lr.references.iter().enumerate() {
                    let span = r.span;
                    println!(
                        "  [{}] ({}) {}:{}:{}-{}:{} (kind: {:?})",
                        i + 1,
                        r.crate_name.cyan(),
                        r.resolved_path().display(),
                        span.start_line(),
                        span.start_col(),
                        span.end_line(),
                        span.end_col(),
                        r.kind
                    );
                }
            }
            None => {
                println!("{} No references found at {} [{:.1} µs]", "NotFound:".yellow().bold(), target, elapsed.as_micros());
            }
        }
    } else {
        let refs = match refs_by_path(&ws, &target) {
            Ok(refs) => refs,
            Err(candidates) => {
                if json {
                    println!("{}", serde_json::json!({"target_symbol": target, "error": "ambiguous method", "candidates": candidates}));
                } else {
                    println!("Ambiguous method {target}. Use a definition location:\n  {}", candidates.join("\n  "));
                }
                return;
            }
        };
        let elapsed = start.elapsed();

        if json {
            let out = serde_json::json!({
                "target_symbol": target,
                "references_count": refs.len(),
                "latency_us": elapsed.as_micros(),
                "references": refs.iter().map(reference_json).collect::<Vec<_>>()
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
            return;
        }

        println!("{} {} reference(s) to {} across workspace [{:.1} µs]:", "Found:".green().bold(), refs.len(), target.cyan(), elapsed.as_micros());

        for (i, r) in refs.iter().enumerate() {
            let span = r.span;
            println!(
                "  [{}] ({}) {}:{}:{}-{}:{} (kind: {:?})",
                i + 1,
                r.crate_name.cyan(),
                r.resolved_path().display(),
                span.start_line(),
                span.start_col(),
                span.end_line(),
                span.end_col(),
                r.kind
            );
        }
    }
}
