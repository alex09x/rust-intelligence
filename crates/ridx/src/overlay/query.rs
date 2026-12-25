/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Symbol resolution, definition lookup, and identifier inspection for document overlays.

use super::macro_args::{is_label, Argument, MacroArgs};
use super::mapping::strip_leading_whitespace_and_comments;
use super::parser::is_rust_ident_continue;
use super::{DocumentOverlay, OverlayDefinition, OverlaySymbol};
use ridx_format::raw_names::{of_bare, path_before, plain, token_at};
use ridx_format::DefKind;

/// Whether what is of `kind` can stand before a `:`: a type with its bounds. A variable or a function there is the name of a field.
fn is_type(kind: DefKind) -> bool {
    matches!(kind, DefKind::TyParam | DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::Trait | DefKind::TyAlias | DefKind::AssocTy)
}

/// What is known of the names of a text besides the text.
pub trait Known {
    /// Whether the name in a macro call is a use of the variable or the item that is called so.
    fn is_use(&self, argument: &Argument) -> bool;

    /// Whether the name at the bytes `name` is the variable that `declared`, a `let` in a macro call before it, declares. `is_only`: no other
    /// variable has this name there.
    fn is_declared_in_call(&self, _name: &std::ops::Range<usize>, _declared: &OverlaySymbol, _is_only: bool) -> bool {
        false
    }
}

impl<F: Fn(&Argument) -> bool> Known for F {
    fn is_use(&self, argument: &Argument) -> bool {
        self(argument)
    }
}

impl DocumentOverlay {
    /// What the macro calls of the text have between their brackets.
    pub fn macro_args(&self) -> &MacroArgs {
        self.macro_args.get_or_init(|| MacroArgs::of(&self.text))
    }

    /// What the name at the bytes `name` is in a macro call. Another word in a string, or one in a comment, is no argument.
    fn argument(&self, name: &std::ops::Range<usize>) -> Option<Argument> {
        self.macro_args().at(name).filter(|argument| argument.literal.is_some() == self.is_opaque(name.start))
    }

    /// Whether the name at the bytes `name` can stand for a variable or an item: not as the name of an argument, or of a field in a macro
    /// call, nor as a word in a string. The link of a doc comment names items.
    pub fn can_be_use(&self, name: &std::ops::Range<usize>) -> bool {
        let is_in_comment = || self.opaque.iter().any(|&(start, end)| (start..end).contains(&name.start) && self.text[start..].starts_with('/'));
        match self.argument(name) {
            Some(argument) => argument.can_be_use(&self.text),
            None => !self.is_opaque(name.start) || is_in_comment(),
        }
    }

    /// Whether the name before `suffix`, whose bytes are `name`, can be a use of something of `kind`. It is none as the name of a field
    /// (`User { name: given }`) or of an argument (`format!("{name}", name = given)`), and in a string that no macro formats. `known`
    /// decides on what only the macro knows.
    fn can_name(&self, kind: DefKind, name: std::ops::Range<usize>, suffix: &str, known: &dyn Known) -> bool {
        let is_opaque = self.is_opaque(name.start);
        let is_label = !is_opaque && is_label(suffix);
        match self.argument(&name) {
            _ if is_label && is_type(kind) => true,
            Some(mut argument) => {
                argument.is_use &= !is_label;
                known.is_use(&argument)
            }
            None if is_label => false,
            // The link of a doc comment names items.
            None => !is_opaque || kind != DefKind::Local,
        }
    }

    /// What the index calls the name or path `written` at byte `at`. The link of a doc comment and a format string name an
    /// item called `r#type` by `type`.
    pub fn index_form(&self, written: &str, at: usize) -> String {
        if self.is_opaque(at) {
            of_bare(written)
        } else {
            plain(written).into_owned()
        }
    }

    /// Whether byte `at` is in a comment or a literal.
    pub fn is_opaque(&self, at: usize) -> bool {
        self.opaque.iter().any(|&(start, end)| (start..end).contains(&at))
    }

    /// Finds a symbol definition at a cursor location within the active buffer.
    pub fn find_definition_at(&self, line: u32, col: u32) -> Option<OverlayDefinition> {
        self.definition_at(line, col, &|argument: &Argument| argument.is_use)
    }

    /// The variables `name` that macro calls before byte `at` declare between their braces, in a block around it, the last one first: what
    /// comes behind `attempt! { let made = 1; }` sees it, if the macro makes no block of that. `scope`: the innermost one around `at`.
    fn declared_in_calls(&self, name: &str, at: usize, scope: usize) -> Vec<&OverlaySymbol> {
        let parent = |id: usize| self.scopes.get(id)?.parent;
        let is_call = |id: usize| self.scopes.get(id).is_some_and(|scope| scope.end_byte <= at && !scope.pattern && self.code_before(scope.start_byte).ends_with('!'));
        let is_seen = |symbol: &&OverlaySymbol| {
            let block = std::iter::successors(Some(symbol.scope_id), |&id| parent(id)).find(|&id| !is_call(id));
            block != Some(symbol.scope_id) && std::iter::successors(Some(scope), |&id| parent(id)).any(|around| Some(around) == block)
        };
        let mut found: Vec<&OverlaySymbol> = self.symbols.iter().filter(|symbol| symbol.kind == DefKind::Local && symbol.name == name).filter(is_seen).collect();
        found.sort_by_key(|symbol| std::cmp::Reverse(symbol.scope_start_byte));
        found
    }

    /// The same. `known` decides on a name in a macro call that only the macro knows.
    fn definition_at(&self, line: u32, col: u32, known: &dyn Known) -> Option<OverlayDefinition> {
        // 1. Direct hit on an existing overlay definition span
        for sym in &self.symbols {
            if line < sym.start_line || line > sym.end_line {
                continue;
            }
            if line == sym.start_line && col < sym.start_col {
                continue;
            }
            if line == sym.end_line && col > sym.end_col {
                continue;
            }
            // `Ok(v) | Err(v)` binds one `v`: each branch's name resolves to the first.
            let sym = if sym.kind == DefKind::Local {
                self.symbols
                    .iter()
                    .find(|o| o.kind == DefKind::Local && o.name == sym.name && o.scope_id == sym.scope_id && o.scope_start_byte == sym.scope_start_byte)
                    .unwrap_or(sym)
            } else {
                sym
            };
            return Some(OverlayDefinition {
                name: sym.name.clone(),
                kind: sym.kind,
                signature: sym.signature.clone(),
                file: self.file_path.clone(),
                start_line: sym.start_line,
                start_col: sym.start_col,
                end_line: sym.end_line,
                end_col: sym.end_col,
            });
        }

        // 2. Identifier at cursor location -> resolve to visible binding in lexical scope
        let (ident, start_b, end_b) = self.get_ident_and_span_at(line, col)?;
        let byte_pos = self.line_char_col_to_byte(line, col);

        let line_start = self.line_starts[line.saturating_sub(1) as usize];
        let ident_start = line_start + start_b;
        let ident_end = line_start + end_b;

        // If the token is part of a qualified path (e.g. `foo::bar` or `foo.bar` or `bar::baz`),
        // across newlines or comments, the single-file lexical overlay lacks path/type semantics:
        // abstain (return None) so the compiled index can resolve it accurately.
        // In a string these belong to the format.
        let is_captured = self.argument(&(ident_start..ident_end)).is_some_and(|argument| argument.literal.is_some());
        let prefix = self.code_before(ident_start);
        if !is_captured && (prefix.ends_with("::") || (prefix.ends_with('.') && !prefix.ends_with(".."))) {
            return None;
        }
        let suffix = strip_leading_whitespace_and_comments(&self.text[ident_end..]);
        if !is_captured && suffix.starts_with("::") {
            return None;
        }

        // Find innermost enclosing scope
        let mut best_scope = 0;
        let mut min_scope_len = usize::MAX;
        for s in &self.scopes {
            if byte_pos >= s.start_byte && byte_pos <= s.end_byte {
                let scope_len = s.end_byte.saturating_sub(s.start_byte);
                if scope_len < min_scope_len {
                    min_scope_len = scope_len;
                    best_scope = s.id;
                }
            }
        }

        // Walk up scope chain to find nearest visible matching symbol
        let name = self.index_form(&ident, ident_start);
        let mut cur = Some(best_scope);
        let mut found = None;
        while let Some(sid) = cur.filter(|_| found.is_none()) {
            let mut best_match: Option<&OverlaySymbol> = None;
            for sym in &self.symbols {
                if sym.scope_id == sid && sym.name == name {
                    let is_visible = match sym.kind {
                        DefKind::Fn | DefKind::Struct | DefKind::Enum | DefKind::Trait | DefKind::TyAlias | DefKind::Const | DefKind::Mod => true,
                        _ => sym.scope_start_byte <= byte_pos,
                    };
                    if is_visible {
                        if let Some(prev) = best_match {
                            if sym.scope_start_byte > prev.scope_start_byte {
                                best_match = Some(sym);
                            }
                        } else {
                            best_match = Some(sym);
                        }
                    }
                }
            }
            found = best_match;
            cur = self.scopes.get(sid).and_then(|s| s.parent);
        }
        let in_calls = self.declared_in_calls(&name, ident_start, best_scope);
        let in_call = in_calls.iter().copied().find(|in_call| {
            let is_later = found.is_none_or(|sym| sym.scope_start_byte < in_call.scope_start_byte);
            is_later && known.is_declared_in_call(&(ident_start..ident_end), in_call, found.is_none() && in_calls.len() == 1)
        });
        let sym = in_call.or(found).filter(|sym| self.can_name(sym.kind, ident_start..ident_end, suffix, known))?;
        Some(OverlayDefinition {
            name: sym.name.clone(),
            kind: sym.kind,
            signature: sym.signature.clone(),
            file: self.file_path.clone(),
            start_line: sym.start_line,
            start_col: sym.start_col,
            end_line: sym.end_line,
            end_col: sym.end_col,
        })
    }

    /// Returns the identifier at a given 1-based (line, char_col) in the buffer.
    #[allow(dead_code)]
    pub fn get_ident_at(&self, line: u32, col: u32) -> Option<String> {
        self.get_ident_and_span_at(line, col).map(|(s, _, _)| s)
    }

    /// Returns the module path prefix before an identifier (e.g. "foo::bar" before "baz"), its names as the index has them.
    pub fn get_path_prefix_at(&self, line: u32, col: u32) -> Option<String> {
        let (_, start_b, _) = self.get_ident_and_span_at(line, col)?;
        let line_idx = line.saturating_sub(1) as usize;
        let line_start = *self.line_starts.get(line_idx)?;
        let ident_start = line_start + start_b;
        let prefix = self.code_before(ident_start);
        if let Some(raw_path) = prefix.strip_suffix("::") {
            let path = raw_path.trim_end();
            return path_before(path, path.len()).map(|path| self.index_form(path, ident_start));
        }
        None
    }

    /// Returns the identifier and its byte start and end offset within the line.
    pub fn get_ident_and_span_at(&self, line: u32, col: u32) -> Option<(String, usize, usize)> {
        let byte_pos = self.line_char_col_to_byte(line, col);
        let line_idx = line.saturating_sub(1) as usize;
        if line_idx >= self.line_starts.len() {
            return None;
        }
        let line_start = self.line_starts[line_idx];
        let line_end = if line_idx + 1 < self.line_starts.len() { self.line_starts[line_idx + 1] } else { self.text.len() };
        let line_text = &self.text[line_start..line_end];
        let col_byte = byte_pos.saturating_sub(line_start).min(line_text.len());

        let char_indices: Vec<(usize, char)> = line_text.char_indices().collect();
        if char_indices.is_empty() {
            return None;
        }

        let mut target_idx = None;
        for (i, &(idx, c)) in char_indices.iter().enumerate() {
            if idx <= col_byte && col_byte < idx + c.len_utf8() {
                target_idx = Some(i);
                break;
            }
        }
        if target_idx.is_none() && col_byte >= line_text.len() {
            target_idx = Some(char_indices.len().saturating_sub(1));
        }

        // The character at the column is part of the identifier, or the one before it is.
        let idx = target_idx?;
        let idx = if is_rust_ident_continue(char_indices[idx].1) { idx } else { idx.checked_sub(1).filter(|&i| is_rust_ident_continue(char_indices[i].1))? };
        let token = token_at(line_text, char_indices[idx].0)?;
        Some((line_text[token.clone()].to_string(), token.start, token.end))
    }

    /// Returns all top-level and item symbols for LSP documentSymbol.
    pub fn document_symbols(&self) -> &[OverlaySymbol] {
        &self.symbols
    }

    /// Finds all references (including declaration) that resolve to the same local definition as (line, col), in the order of the text.
    #[cfg(test)]
    pub fn find_local_binding_references(&self, line: u32, col: u32) -> Vec<(u32, u32, u32, u32)> {
        self.local_binding_references(line, col, &|argument: &Argument| argument.is_use)
    }

    /// The places that resolve to the same local definition as (line, col), with its declaration, in the order of the text. `known` decides
    /// on the names in macro calls that only the macro knows.
    pub fn local_binding_references(&self, line: u32, col: u32, known: &dyn Known) -> Vec<(u32, u32, u32, u32)> {
        let Some(target_def) = self.definition_at(line, col, known) else {
            return Vec::new();
        };

        // Only local bindings (let bindings, parameters) are handled by local fast path
        if target_def.kind != ridx_format::DefKind::Local {
            return Vec::new();
        }

        let target_name = &target_def.name;
        let is_it = |line: u32, col: u32| {
            let resolved = self.definition_at(line, col, known);
            resolved.is_some_and(|it| it.start_line == target_def.start_line && it.start_col == target_def.start_col && it.file == target_def.file)
        };
        // All real code identifier tokens across the document, and the names in strings.
        let in_code = find_document_matching_identifiers(&self.text, target_name);
        let is_named = |argument: &&Argument| of_bare(&self.text[argument.name.clone()]) == *target_name;
        let in_strings = self.macro_args().in_strings().filter(is_named).map(|argument| {
            let (line, start) = self.byte_to_char_line_col(argument.name.start);
            (line, start, start + self.text[argument.name.clone()].chars().count() as u32)
        });
        let all = in_code.into_iter().chain(in_strings).filter(|&(line, start, _)| is_it(line, start));
        let mut results: Vec<(u32, u32, u32, u32)> = all.map(|(line, start, end)| (line, start, line, end)).collect();
        results.sort_unstable();
        results.dedup();
        results
    }
}

pub use super::scan::find_document_matching_identifiers;
