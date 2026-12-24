/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Parameter and receiver formatting helpers for `Inline into all callers`.

pub(crate) use super::action_inline_callers_format::format_inlined_call;
pub(crate) use super::action_inline_callers_params::{is_primitive_scalar, is_writable_binding_type, normalize_param_type_for_binding, parse_fn_params, FnParamInfo, SelfKind};
use super::action_parse::{follows_keyword, in_ident};
use ridx_format::raw_names;

fn skip_balanced_backwards(bytes: &[u8], close_idx: usize, close_ch: u8, open_ch: u8) -> Option<usize> {
    if bytes.get(close_idx)? != &close_ch {
        return None;
    }
    let mut depth = 0usize;
    let mut i = close_idx;
    loop {
        let b = bytes[i];
        if b == close_ch {
            depth += 1;
        } else if b == open_ch {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    None
}

pub(crate) fn find_path_start(masked: &str, ref_byte: usize) -> usize {
    let before = &masked[..ref_byte];
    let trimmed = before.trim_end();
    if !trimmed.ends_with("::") {
        return ref_byte;
    }
    let mb = masked.as_bytes();
    let mut p = trimmed.len() - 2;
    loop {
        while p > 0 && mb[p - 1].is_ascii_whitespace() {
            p -= 1;
        }
        if p == 0 {
            return 0;
        }
        if mb[p - 1] == b'>' {
            if let Some(open) = skip_balanced_backwards(mb, p - 1, b'>', b'<') {
                p = open;
                while p > 0 && mb[p - 1].is_ascii_whitespace() {
                    p -= 1;
                }
                if p >= 2 && &mb[p - 2..p] == b"::" {
                    p -= 2;
                    while p > 0 && mb[p - 1].is_ascii_whitespace() {
                        p -= 1;
                    }
                }
            } else {
                break;
            }
        }
        let id_end = p;
        while p > 0 && in_ident(masked, p - 1) {
            p -= 1;
        }
        if p == id_end {
            break;
        }
        let mut q = p;
        while q > 0 && mb[q - 1].is_ascii_whitespace() {
            q -= 1;
        }
        if q >= 2 && &mb[q - 2..q] == b"::" {
            p = q - 2;
        } else {
            break;
        }
    }
    p
}

pub(crate) fn contains_recursive_call(masked_body: &str, fn_name: &str) -> bool {
    // A local of the same name (`let new = |r| …;`) is what a bare `new(…)` calls.
    let shadowed = raw_names::places(masked_body, fn_name).any(|name| {
        let is_mut = follows_keyword(masked_body, name.start, "mut");
        let binding = if is_mut { masked_body[..name.start].trim_end().len() - "mut".len() } else { name.start };
        follows_keyword(masked_body, binding, "let")
    });
    raw_names::places(masked_body, fn_name).filter(|name| masked_body[name.end..].trim_start().starts_with('(')).any(|name| {
        let before = &masked_body[..name.start];
        if let Some(receiver) = before.strip_suffix('.').map(str::trim_end) {
            receiver.strip_suffix("self").is_some_and(|head| !head.ends_with(|c: char| c.is_alphanumeric() || c == '_'))
        } else if let Some(owner) = before.strip_suffix("::") {
            owner.trim_end().ends_with("Self")
        } else {
            !shadowed
        }
    })
}

pub(crate) fn is_caller_return_compatible(src: &str, masked: &str, starts: &[usize], ref_byte: usize, callee_ret: &str) -> bool {
    let callee_is_result = callee_ret.contains("Result");
    let callee_is_option = callee_ret.contains("Option");
    if !callee_is_result && !callee_is_option {
        return false;
    }
    let Some(caller_fn) = super::action_parse_enclosing::find_enclosing_fn_at_cursor(src, masked, starts, ref_byte) else {
        return false;
    };
    let super::action_parse::ItemKindInfo::Fn { ret_src, .. } = &caller_fn.kind else {
        return false;
    };
    let Some(r) = ret_src.as_deref() else {
        return false;
    };
    if callee_is_result {
        r.contains("Result")
    } else if callee_is_option {
        r.contains("Option")
    } else {
        false
    }
}
