/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Precomputed O(1) return-type -> factory-function lookup index for unindexed Cargo target rename.

use super::rename_parse::has_self_receiver;
use super::WorkspaceIndex;
use crate::format::DefKind;
use crate::raw_names::{of_token, tokens};
use std::collections::{HashMap, HashSet};

/// Compact pre-indexed function or associated function whose signature return type mentions a workspace nominal type.
#[derive(Debug, Clone)]
pub struct FactoryFnCandidate {
    pub reader_crate: String,
    pub fn_name: String,
    /// `None` for free `DefKind::Fn`; `Some(fty_short)` for `DefKind::AssocFn` on a non-UFCS parent path.
    pub parent_short: Option<String>,
    /// True when `AssocFn` has a `self` receiver and is not a standard conversion/clone trait method.
    pub dot_eligible: bool,
    /// True when `dot_eligible` holds and every `AssocFn` with `fn_name` in the same shard returns this nominal type.
    pub all_shard_assoc_return_owner: bool,
}

fn extract_return_nominal_idents<'a>(sig: &'a str, known_types: &HashSet<String>) -> Vec<&'a str> {
    let Some((_, ret)) = sig.split_once("->") else {
        return Vec::new();
    };
    let mut out: Vec<&'a str> = Vec::new();
    for name in tokens(ret).map(|token| of_token(&ret[token])) {
        if known_types.contains(name) && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// Builds a workspace-wide map `return_type_short -> Vec<FactoryFnCandidate>` in a single pass per shard.
pub fn build_factory_return_index(ws: &WorkspaceIndex, type_def_crates_by_name: &HashMap<String, HashSet<String>>) -> HashMap<String, Vec<FactoryFnCandidate>> {
    let known_types: HashSet<String> = type_def_crates_by_name.keys().cloned().collect();
    let mut out: HashMap<String, Vec<FactoryFnCandidate>> = HashMap::new();
    if known_types.is_empty() {
        return out;
    }

    for (ri, reader) in ws.readers.iter().enumerate() {
        if ws.is_reader_external(ri) {
            continue;
        }
        let rc = reader.crate_name();
        let defs = reader.definitions();

        // Pass 1: intersect return-type sets per `AssocFn` short name within this shard so we never rescan `defs`.
        let mut common_assoc_ret: HashMap<&str, Vec<&str>> = HashMap::new();
        for d in defs {
            if DefKind::from(d.kind) != DefKind::AssocFn || d.sig_offset() == 0 {
                continue;
            }
            let fn_name = reader.get_str(d.name_offset());
            let sig = reader.get_str(d.sig_offset());
            let ret_tys = extract_return_nominal_idents(sig, &known_types);
            common_assoc_ret.entry(fn_name).and_modify(|cur| cur.retain(|t| ret_tys.contains(t))).or_insert(ret_tys);
        }

        // Pass 2: record compact `FactoryFnCandidate` entries keyed by returned nominal short name.
        for d in defs {
            let dk = DefKind::from(d.kind);
            if d.sig_offset() == 0 || !matches!(dk, DefKind::Fn | DefKind::AssocFn) {
                continue;
            }
            let fn_name = reader.get_str(d.name_offset());
            let sig = reader.get_str(d.sig_offset());
            let ret_tys = extract_return_nominal_idents(sig, &known_types);
            if ret_tys.is_empty() {
                continue;
            }
            if dk == DefKind::Fn {
                for &ret_ty in &ret_tys {
                    out.entry(ret_ty.to_string()).or_default().push(FactoryFnCandidate {
                        reader_crate: rc.to_string(),
                        fn_name: fn_name.to_string(),
                        parent_short: None,
                        dot_eligible: false,
                        all_shard_assoc_return_owner: false,
                    });
                }
            } else if let Some((parent, _)) = reader.get_str(d.path_offset()).rsplit_once("::") {
                if parent.trim_start().starts_with('<') {
                    continue;
                }
                let fty_short = parent.trim().split('<').next().unwrap_or(parent).rsplit("::").next().unwrap_or("");
                let dot_eligible = has_self_receiver(sig) && !matches!(fn_name, "clone" | "default" | "into" | "from" | "as_ref" | "as_mut" | "deref" | "borrow");
                if fty_short.is_empty() && !dot_eligible {
                    continue;
                }
                for &ret_ty in &ret_tys {
                    let all_same = dot_eligible && common_assoc_ret.get(fn_name).is_some_and(|v| v.contains(&ret_ty));
                    out.entry(ret_ty.to_string()).or_default().push(FactoryFnCandidate {
                        reader_crate: rc.to_string(),
                        fn_name: fn_name.to_string(),
                        parent_short: Some(fty_short.to_string()),
                        dot_eligible,
                        all_shard_assoc_return_owner: all_same,
                    });
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_types_a_function_returns() {
        let known: HashSet<String> = ["r#type", "gen", "Made", "types"].map(String::from).into();
        let returned = |signature| extract_return_nominal_idents(signature, &known);
        assert_eq!(returned("fn(Made) -> Result<old::r#type, r#type>"), ["r#type"]);
        assert_eq!(returned("fn() -> (&'Made u8, Vec<Made>, types)"), ["Made", "types"]);
        assert_eq!(returned("fn() -> Option<(r#gen, r#Made)>"), ["gen", "Made"]);
        assert!(returned("fn(Made)").is_empty() && returned("fn() -> (MadeUp, r#Type)").is_empty());
    }
}
