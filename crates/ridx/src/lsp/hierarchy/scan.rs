/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Source text scanning helpers for call and type hierarchies.

use ridx_format::{DefEntry, DefKind, WorkspaceIndex, WorkspaceSymbol};
use ridx_syntax::{SyntaxKind as K, Token, TokenKind as T};
use std::collections::HashMap;
use std::path::Path;

/// Whether the name at 1-based `(line, col)` is the one a `fn` declares (`fn get_aabb(&self)`).
pub(crate) fn is_fn_declaration_name(lines: &[&str], line: u32, col: u32) -> bool {
    let Some(text) = lines.get(line.saturating_sub(1) as usize) else { return false };
    let before: String = text.chars().take(col.saturating_sub(1) as usize).collect();
    let before = before.trim_end();
    before.strip_suffix("fn").is_some_and(|rest| rest.is_empty() || rest.ends_with(|c: char| !(c.is_alphanumeric() || c == '_')))
}

pub(crate) fn is_call_site_in_lines(lines: &[&str], span_end_line: u32, span_end_col: u32) -> bool {
    let l_idx = span_end_line.saturating_sub(1) as usize;
    if l_idx >= lines.len() {
        return false;
    }
    let line_chars: Vec<char> = lines[l_idx].chars().collect();
    let char_offset = span_end_col.saturating_sub(1) as usize;

    let check_from = |offset: usize| -> bool {
        let mut rest: String = line_chars.iter().skip(offset).collect();
        if rest.trim().is_empty() {
            for next_l in lines.iter().skip(l_idx + 1).take(3) {
                rest.push('\n');
                rest.push_str(next_l);
                if !next_l.trim().is_empty() {
                    break;
                }
            }
        }
        let trimmed = rest.trim_start();
        if trimmed.starts_with('(') {
            return true;
        }
        if trimmed.starts_with("::<") {
            if let Some(pos) = trimmed.find('(') {
                let between = &trimmed[3..pos];
                if between.contains('>') {
                    return true;
                }
            }
        }
        false
    };

    if check_from(char_offset) {
        return true;
    }
    if char_offset < line_chars.len() && (line_chars[char_offset].is_alphanumeric() || line_chars[char_offset] == '_') && check_from(char_offset + 1) {
        return true;
    }
    false
}

#[allow(dead_code)]
pub(crate) fn is_call_site(file: &str, span_end_line: u32, span_end_col: u32) -> bool {
    let content = std::fs::read_to_string(file).ok();
    let Some(ref text) = content else {
        return false;
    };
    let lines: Vec<&str> = text.lines().collect();
    is_call_site_in_lines(&lines, span_end_line, span_end_col)
}

/// The token that the function whose first ones are `tokens` ends with: the brace that closes its body, or its `;`.
fn end_of_function<'t>(tokens: impl IntoIterator<Item = &'t Token>) -> Option<&'t Token> {
    let (mut braces, mut brackets) = (0u32, 0u32);
    tokens.into_iter().find(|token| {
        match token.kind {
            T::LParen | T::LBracket if braces == 0 => brackets += 1,
            T::RParen | T::RBracket if braces == 0 => brackets = brackets.saturating_sub(1),
            T::LBrace if brackets == 0 => braces += 1,
            T::RBrace if braces == 1 && brackets == 0 => return true,
            T::RBrace if brackets == 0 => braces = braces.saturating_sub(1),
            // That of `[u8; 4]` ends nothing.
            T::Semi => return braces == 0 && brackets == 0,
            _ => {}
        }
        false
    })
}

/// The last line of the function that is declared on the line `start_line_1based`.
pub(crate) fn find_function_body_end_line(lines: &[&str], start_line_1based: u32) -> u32 {
    let start = (start_line_1based.saturating_sub(1) as usize).min(lines.len());
    let text = lines[start..].join("\n");
    let end = end_of_function(&ridx_syntax::lex(&text)).map(|token| start + text[..token.range().start].matches('\n').count() + 1);
    end.unwrap_or(lines.len()) as u32
}

/// The last line of each function of `text`, by the line and the column that its name starts at.
fn function_ends(text: &str) -> HashMap<(u32, u32), u32> {
    let tree = ridx_syntax::parse(text);
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1)).collect();
    let line_of = |byte: usize| starts.partition_point(|&start| start <= byte);
    let place_of = |name: usize| (line_of(name) as u32, text[starts[line_of(name) - 1]..name].chars().count() as u32 + 1);
    let functions = tree.descendants(tree.root()).filter(|&node| tree.kind(node) == K::Fn);
    // The node of one that is not written to its end stops before the body.
    let whole = |function| Some(tree.range(function).end - 1).filter(|&last| matches!(text.as_bytes()[last], b'}' | b';'));
    let end = |function| Some((place_of(tree.range(tree.child(function, K::Name)?).start), line_of(whole(function)?) as u32));
    let mut ends: HashMap<_, _> = functions.filter_map(end).collect();
    // Nor has the tree those in the call of a macro.
    let tokens = tree.tokens_of(tree.root());
    for (number, _) in tokens.iter().enumerate().filter(|(_, token)| token.kind == T::Fn) {
        let mut behind = tokens[number + 1..].iter().filter(|token| !matches!(token.kind, T::Whitespace | T::LineComment | T::BlockComment));
        if let Some(name) = behind.next().filter(|token| matches!(token.kind, T::Ident | T::RawIdent)) {
            let end = || end_of_function(behind).map_or(starts.len(), |token| line_of(token.range().start)) as u32;
            ends.entry(place_of(name.range().start)).or_insert_with(end);
        }
    }
    ends
}

/// The functions of a file, as every shard that indexes the file has them.
pub(crate) struct FunctionsOf<'a> {
    ws: &'a WorkspaceIndex,
    /// By shard: its number, that of the file in it, and the functions, the last one first.
    shards: Vec<(usize, u32, Vec<&'a DefEntry>)>,
    /// The last line of a function, by the place of its name.
    ends: HashMap<(u32, u32), u32>,
}

impl<'a> FunctionsOf<'a> {
    pub fn new(ws: &'a WorkspaceIndex, file: &str, text: &str) -> Self {
        let functions = |reader_idx: usize| {
            let reader = &ws.readers()[reader_idx];
            let fid = ws.target_file_id_for_reader(reader_idx, file)?;
            let is_function = |def: &&DefEntry| def.span.file_id == fid && matches!(DefKind::from(def.kind), DefKind::Fn | DefKind::AssocFn);
            let mut functions: Vec<_> = reader.definitions().iter().filter(is_function).collect();
            functions.sort_by_key(|def| std::cmp::Reverse(def.span.start_line));
            Some((reader_idx, fid, functions))
        };
        Self { ws, shards: ws.reader_indices_for_file(file).into_iter().filter_map(functions).collect(), ends: function_ends(text) }
    }

    /// The function whose body contains `line`, and the last line of that body: of every shard the latest-starting one whose body in the text, `lines`,
    /// reaches the line, and across shards the one starting latest. Of equal start lines the shard that comes first in
    /// `reader_indices_for_file` is kept. The lib target of a crate indexes a file without its `#[cfg(test)]` functions, which exist only in the test
    /// target's shard, so a shard without a containing function does not end the lookup, and a function nested in one the other shard also holds wins
    /// whichever shard sorts first.
    pub fn around(&mut self, line: u32, lines: &[&str]) -> Option<(WorkspaceSymbol<'a>, u32)> {
        // (shard, file id, definition, body end) of the best candidate so far
        let mut best: Option<(usize, u32, &DefEntry, u32)> = None;
        for (reader_idx, fid, functions) in &self.shards {
            let first = functions.partition_point(|def| def.span.start_line > line);
            // Candidates come latest first: one not starting after the best found so far cannot win, nor can any after it.
            for def in functions[first..].iter().take_while(|def| best.is_none_or(|(_, _, best, _)| def.span.start_line > best.span.start_line)) {
                let end = *self.ends.entry((def.span.start_line, def.span.start_col)).or_insert_with(|| find_function_body_end_line(lines, def.span.start_line));
                if line <= end {
                    best = Some((*reader_idx, *fid, def, end));
                    break;
                }
            }
        }
        let (reader_idx, fid, def, end) = best?;
        let reader = &self.ws.readers()[reader_idx];
        let symbol = WorkspaceSymbol {
            crate_name: reader.crate_name(),
            name: reader.get_str(def.name_offset),
            path: reader.get_str(def.path_offset),
            kind: DefKind::from(def.kind),
            file: reader.get_file(fid),
            span: def.span,
            signature: (def.sig_offset > 0).then(|| reader.get_str(def.sig_offset)),
            is_macro_expansion: def.is_macro_expansion(),
            source_root: self.ws.source_root_at(reader_idx),
            unit_key: None,
        };
        Some((symbol, end))
    }
}

/// The function of `file` whose body contains `call_line`: see [`FunctionsOf::around`].
#[cfg(test)]
pub(crate) fn find_enclosing_function<'a>(ws: &'a WorkspaceIndex, file: &str, call_line: u32, file_lines: &[&str]) -> Option<(WorkspaceSymbol<'a>, u32)> {
    FunctionsOf::new(ws, file, &file_lines.join("\n")).around(call_line, file_lines)
}

pub(crate) fn strip_leading_generics(s: &str) -> &str {
    let trimmed = s.trim_start();
    if !trimmed.starts_with('<') {
        return trimmed;
    }
    let mut depth = 0;
    for (i, c) in trimmed.char_indices() {
        if c == '<' {
            depth += 1;
        } else if c == '>' {
            depth -= 1;
            if depth == 0 {
                return trimmed[i + 1..].trim_start();
            }
        }
    }
    trimmed
}

pub(crate) fn parse_impl_line(line: &str) -> (Option<String>, Option<String>) {
    let s = line.trim();
    let after_impl = match s.strip_prefix("impl") {
        Some(rest) => rest.trim_start(),
        None => return (None, None),
    };
    let without_generics = strip_leading_generics(after_impl);
    if let Some((trait_part, target_part)) = without_generics.split_once(" for ") {
        let trait_name = trait_part.split_whitespace().last().and_then(|p| p.split('<').next()).map(|p| p.to_string());
        let target_name = target_part.split_whitespace().next().and_then(|p| p.split('<').next()).map(|p| p.trim_matches('{').to_string());
        (trait_name, target_name)
    } else {
        (None, None)
    }
}

pub(crate) fn get_impl_line(lines: &[&str], line_idx: usize) -> Option<String> {
    if line_idx >= lines.len() {
        return None;
    }
    if lines[line_idx].trim_start().starts_with("impl") {
        let mut full = lines[line_idx].to_string();
        for next_line in lines.iter().skip(line_idx + 1).take(4) {
            if full.contains('{') || full.contains(';') {
                break;
            }
            full.push(' ');
            full.push_str(next_line.trim());
        }
        return Some(full);
    }
    for back in 1..=4.min(line_idx) {
        let prev_idx = line_idx - back;
        if lines[prev_idx].trim_start().starts_with("impl") {
            let mut full = lines[prev_idx].to_string();
            for l in lines.iter().skip(prev_idx + 1).take(5) {
                full.push(' ');
                full.push_str(l.trim());
                if full.contains('{') || full.contains(';') {
                    break;
                }
            }
            return Some(full);
        }
    }
    None
}

pub(crate) fn get_impl_line_from_file(path: &Path, line_1based: u32) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let f = std::fs::File::open(path).ok()?;
    let reader = BufReader::new(f);
    let start = line_1based.saturating_sub(4).max(1) as usize;
    let end = (line_1based + 5) as usize;
    let mut window = Vec::new();
    for (idx, line_res) in reader.lines().enumerate() {
        let line_no = idx + 1;
        if line_no > end {
            break;
        }
        if line_no >= start {
            let l = line_res.ok()?;
            window.push(l);
        }
    }
    let target_idx = (line_1based as usize).saturating_sub(start);
    let refs: Vec<&str> = window.iter().map(|s| s.as_str()).collect();
    get_impl_line(&refs, target_idx)
}

pub(crate) fn find_definition_path_in_workspace<'a>(ws: &'a WorkspaceIndex, file_str: &str, start_line: u32) -> Option<&'a str> {
    if file_str.is_empty() {
        return None;
    }
    for idx in ws.reader_indices_for_file(file_str) {
        let Some(target) = ws.target_file_for_reader(idx, file_str) else {
            continue;
        };
        let reader = &ws.readers()[idx];

        if let Some(fid) = reader.find_file_id(target.as_ref()) {
            if let Some(def) =
                reader.definitions().iter().find(|d| d.span.file_id == fid && matches!(DefKind::from(d.kind), DefKind::Fn | DefKind::AssocFn) && d.span.start_line == start_line)
            {
                return Some(reader.get_str(def.path_offset));
            }
        }
    }
    None
}
