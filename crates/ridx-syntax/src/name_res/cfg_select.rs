/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Calls of macros that the text of the crate does not declare: those of other crates, and `cfg_select!`, which the compiler expands
//! by itself.

use super::cfg::eval_cfg_tokens;
use super::db::{CrateId, ItemDb};
use super::mbe_parse::{take_delimited, MacroRulesDef};
use super::mod_macro_scope::has_scope_item_kw;
use crate::lexer::lex;
use crate::parser::fragment::{Call, Fragment};
use crate::token::{Token, TokenKind as T};

/// The body of the macro that `path` is in the module `module_path` of `krate`, with the name of its crate.
pub fn macro_of<'d>(db: &'d dyn ItemDb, krate: CrateId, module_path: &str, path: &str) -> Option<(&'d str, &'d str)> {
    db.macro_rules_with_crate(krate, module_path, path).filter(|(_, of)| !says_nothing(path, of))
}

/// Whether the body that the macro `path` has in the crate `of` is not what the compiler expands it to.
pub fn says_nothing(path: &str, of: &str) -> bool {
    is_cfg_select(path) && matches!(of, "core" | "std")
}

/// Whether `path` can name the macro of the standard library.
pub fn is_cfg_select(path: &str) -> bool {
    let parts: Vec<&str> = path.split("::").map(str::trim).filter(|part| !part.is_empty()).collect();
    matches!(parts[..], ["cfg_select"] | ["core" | "std", "cfg_select"])
}

/// The items that the call `path!(inner)` in the module `module_path` of `krate` stands for. `None` also for a macro that makes none.
pub(super) fn items_of_call(db: &dyn ItemDb, krate: CrateId, module_path: &str, path: &str, inner: &str) -> Option<String> {
    let Some((body, dollar_crate)) = macro_of(db, krate, module_path, path) else {
        return chosen_arm(path, inner, db, krate).map(str::to_string);
    };
    if !has_scope_item_kw(inner) && !has_scope_item_kw(body) && !body.contains('!') {
        return None;
    }
    MacroRulesDef::of_body(body)?.expand(inner, dollar_crate)
}

/// What is in the first arm of `cfg_select! { unix => { … } _ => { … } }` whose condition holds. `None` for another macro.
pub fn chosen_arm<'s>(path: &str, inner: &'s str, db: &dyn ItemDb, krate: CrateId) -> Option<&'s str> {
    if !is_cfg_select(path) {
        return None;
    }
    let tokens: Vec<Token> = lex(inner).into_iter().filter(|t| !t.is_trivia()).collect();
    let mut at = 0;
    while at < tokens.len() {
        let arrow = at + tokens[at..].windows(2).position(|pair| pair[0].kind == T::Eq && pair[0].is_joint() && pair[1].kind == T::Gt)?;
        let holds = tokens[at].kind == T::Underscore || eval_cfg_tokens(inner, &tokens[at..arrow], db, krate);
        let start = arrow + 2;
        let (arm, end) = match take_delimited(&tokens, start).filter(|_| tokens[start].kind == T::LBrace) {
            Some((_, end)) => (&inner[tokens[start].end as usize..tokens[end - 1].start as usize], end),
            None => {
                let (end, _) = Call::new(inner, &tokens).fragment(&tokens, start, Fragment::Expr)?;
                (inner.get(tokens[start].start as usize..tokens[end - 1].end as usize)?, end)
            }
        };
        if holds {
            return Some(arm);
        }
        at = end + usize::from(tokens.get(end).is_some_and(|t| t.kind == T::Comma));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Unix;
    impl ItemDb for Unix {
        fn cfg_flag(&self, _: CrateId, key: &str) -> bool {
            key == "unix"
        }
        fn cfg_key_value(&self, _: CrateId, _: &str, _: &str) -> bool {
            false
        }
    }

    #[test]
    fn the_first_arm_whose_condition_holds_is_taken() {
        let arm = |call: &str| chosen_arm("cfg_select", call, &Unix, CrateId(0)).map(|arm| arm.trim().to_string());
        assert_eq!(arm("windows => { mod a; } all(unix, not(windows)) => { mod b; use b::{c, d}; } _ => { mod e; }").as_deref(), Some("mod b; use b::{c, d};"));
        assert_eq!(arm("windows => { mod a; } _ => { mod e; }").as_deref(), Some("mod e;"));
        assert_eq!(arm("windows => 1, unix => f(2, 3), _ => 4,").as_deref(), Some("f(2, 3)"));
        assert_eq!(arm("windows => g::<u8, u16>(), unix => f::<u8, u16>(2) + 1, _ => 4").as_deref(), Some("f::<u8, u16>(2) + 1"));
        assert_eq!(arm("windows => { mod a; }"), None);
        let is_taken = |path: &str| chosen_arm(path, "_ => { mod e; }", &Unix, CrateId(0)).is_some();
        assert_eq!(["::core::cfg_select", "std::cfg_select", "cfg_if", "other::cfg_select"].map(is_taken), [true, true, false, false]);
    }
}
