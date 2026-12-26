/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names of modules in `pub(in crate::shapes)`. The index has none of them.

use super::found::Found;
use super::target::Target;
use super::typed::{Same, Texts, Uses};
use super::uses::{is_keyword, text_of, uri_of};
use super::without_index::{item_at, own_name};
use super::{byte_at, edited, of_index, Asked, IndexView, World};
use crate::lsp::closed_files::is_of_library;
use crate::lsp::error::LspResult;
use crate::lsp::position_converter::Moved;
use ridx_format::{raw_names, DefKind};
use ridx_syntax::{Token, TokenKind as T};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

impl IndexView {
    /// `answer`, that to a question about the uses of a name, with those of a module there.
    pub(super) fn with_visibilities(&mut self, msg: &Value, answer: Value, mut world: World<'_>) -> LspResult<Value> {
        let (asked, files) = (Asked::of(msg), edited(world.mr, world.ov));
        let Some((ws, at)) = world.mr.find_workspace_for_path(Path::new(&asked.file)).zip(asked.at) else { return Ok(answer) };
        let text = text_of(&asked, &mut world);
        let Some(word) = raw_names::token_at(&text, byte_at(&text, at)).filter(|_| !is_of_library(ws, &asked.file)) else { return Ok(answer) };
        let (name, texts) = (raw_names::of_token(&text[word.clone()]), Texts { ws, now: world.ov, files: &files });
        let is_module = |def: &ridx_format::ResolvedDefinition<'_>| def.kind == DefKind::Mod && raw_names::is_token_of(name, own_name(def));
        let Some(Ok(def)) = Some(name).filter(|name| !is_keyword(name)).and_then(|_| item_at(&asked, (at, &text, word.start), &texts, false)) else { return Ok(answer) };
        if !is_module(&def) {
            return Ok(answer);
        }
        let target = Target::Indexed(def, HashSet::new(), None);
        let (uses, mut conv, mut found) = (Uses { texts, name, target: &target }, of_index(&files), Found::new(msg, answer));
        for (file, _) in self.sources.of(ws).iter().filter(|(file, _)| found.is_about(file, &asked) && uses.can_be_in(file)).cloned().collect::<Vec<_>>() {
            let Some(now) = texts.text_now(&file).filter(|now| now.contains(name) && now.match_indices('(').any(|(at, _)| now[at + 1..].trim_start().starts_with("in"))) else {
                continue;
            };
            let places: HashSet<(u32, u32)> = in_paths(&now, name).into_iter().map(|at| line_and_col(&now, at)).collect();
            if places.is_empty() {
                continue;
            }
            let moved = files.get(&file).cloned().unwrap_or_else(|| Arc::new(Moved::new(now.to_string(), now.to_string())));
            let mut names = uses.told(&file, &moved, |line, col| places.contains(&(line, col)), &mut conv);
            names.retain(|(_, same)| *same == Same::Yes);
            found.add((&file, &uri_of(&file, texts.now), &moved), DefKind::Mod, name, names)?;
        }
        Ok(found.value)
    }
}

/// Where the names `name` start in `pub(in …)`s of `text`, those of fields among them.
fn in_paths(text: &str, name: &str) -> Vec<usize> {
    let tokens: Vec<Token> = ridx_syntax::lex(text).into_iter().filter(|token| !token.is_trivia()).collect();
    let starts = tokens.windows(3).enumerate().filter(|(_, first)| first.iter().map(|token| token.kind).eq([T::Pub, T::LParen, T::In]));
    let paths = starts.flat_map(|(start, _)| tokens[start + 3..].iter().take_while(|token| token.kind != T::RParen));
    paths.filter(|token| raw_names::is_token_of(token.text(text), name)).map(|token| token.start as usize).collect()
}

/// The line of the byte `at` of `text`, from 0, and its column in characters, from 1.
pub(super) fn line_and_col(text: &str, at: usize) -> (u32, u32) {
    let start = text[..at].rfind('\n').map_or(0, |end| end + 1);
    (text[..at].matches('\n').count() as u32, text[start..at].chars().count() as u32 + 1)
}
