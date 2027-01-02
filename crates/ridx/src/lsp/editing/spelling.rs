/*
 * Rust Intelligence — compiler-backed Rust code intelligence
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! The names in code that goes into a file, spelled for its edition. The index calls an item `gen` that a crate of
//! edition 2024 has to write `r#gen` (see [`raw_names`]), and so does everything made from the index's paths, types and
//! signatures: the `use` a completion adds, a type written out, the members of a trait.

use super::action_parse::{line_starts_of, utf16_pos_to_byte};
use super::cargo_meta::edition_year;
use crate::lsp::protocol::uri_to_path;
use crate::overlay::OverlayManager;
use ridx_format::{format_string, raw_names};
use ridx_syntax::{lex, token_at, Token, TokenKind};
use serde_json::Value;
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Spells the names in what the answer to `msg`, a request of `method`, writes into files: in the edits of a code action,
/// a rename or an inlay hint, each for the edition of the file it goes into. `roots`: the root files of the crates that compile a file.
pub(crate) fn spell_answer(method: &str, msg: &Value, answer: &mut Value, overlays: &OverlayManager, roots: Roots<'_>) {
    if matches!(method, "textDocument/codeAction" | "codeAction/resolve" | "textDocument/rename" | "textDocument/inlayHint") || method.starts_with("ridx/") {
        let file = uri_to_path(msg["params"]["textDocument"]["uri"].as_str().unwrap_or_default());
        Files { overlays, roots, seen: HashMap::new() }.spell(answer, &file);
    }
}

type Roots<'a> = &'a dyn Fn(&str) -> Vec<PathBuf>;

/// The files an answer writes into.
struct Files<'a> {
    overlays: &'a OverlayManager,
    roots: Roots<'a>,
    seen: HashMap<String, Known>,
}

/// What was asked of a file.
#[derive(Default)]
struct Known {
    edition: OnceCell<u16>,
    /// Its text, where its lines start, and its tokens.
    source: OnceCell<(String, Vec<usize>, Vec<Token>)>,
}

impl Files<'_> {
    /// Spells the edits in `part` of an answer, those of `file` where it does not name theirs.
    fn spell(&mut self, part: &mut Value, file: &str) {
        match part {
            Value::Array(parts) => parts.iter_mut().for_each(|part| self.spell(part, file)),
            Value::Object(fields) if fields.contains_key("newText") && fields.contains_key("range") => {
                let written = fields["newText"].as_str().and_then(|text| self.written(text, &fields["range"]["start"], file));
                if let Some(written) = written {
                    fields.insert("newText".into(), written.into());
                }
            }
            Value::Object(fields) => {
                let named = fields.get("textDocument").and_then(|document| document["uri"].as_str()).map(uri_to_path);
                for (key, part) in fields {
                    match part {
                        Value::Object(changes) if key == "changes" => changes.iter_mut().for_each(|(uri, edits)| self.spell(edits, &uri_to_path(uri))),
                        part => self.spell(part, named.as_deref().unwrap_or(file)),
                    }
                }
            }
            _ => {}
        }
    }

    /// `text` as it has to be written at `at` of `file`, where that is something else. A string or a comment has a name
    /// bare: `{type}` in a format string is the variable `r#type`. The code in a string of an attribute has it as code does.
    fn written(&mut self, text: &str, at: &Value, file: &str) -> Option<String> {
        let known = self.seen.entry(file.to_string()).or_default();
        let bare = text.strip_prefix("r#").filter(|_| raw_names::token_at(text, 0) == Some(0..text.len()));
        // Packages of two editions can compile one file.
        let edition = || (self.roots)(file).iter().map(|root| edition_year(root)).max().unwrap_or_else(|| edition_year(Path::new(file)));
        let code = spelled(text, || *known.edition.get_or_init(edition));
        if bare.is_none() && code == text {
            return None;
        }
        let (source, lines, tokens) = known.source.get_or_init(|| {
            let text = self.overlays.get(file).map(|overlay| overlay.text.clone()).or_else(|| std::fs::read_to_string(file).ok()).unwrap_or_default();
            let (lines, tokens) = (line_starts_of(&text), lex(&text));
            (text, lines, tokens)
        });
        let number = |key: &str| at[key].as_u64().and_then(|n| u32::try_from(n).ok());
        let byte = number("line").zip(number("character")).and_then(|(line, column)| utf16_pos_to_byte(source, lines, line, column));
        // An edit before a comment is not in it.
        let is_in_text = byte.and_then(|byte| Some((byte, token_at(tokens, byte as u32)?))).is_some_and(|(byte, at)| {
            let token = tokens[at];
            let is_argument = || format_string::names(token.text(source)).into_iter().any(|name| token.range().start + name.start == byte);
            token.range().start < byte && holds_text(token.kind) && !source[byte..].starts_with("r#") && (!is_code(source, tokens, at) || is_argument())
        });
        let written = if is_in_text { bare.unwrap_or(text) } else { &*code };
        (written != text).then(|| written.to_string())
    }
}

/// Whether the token `at` of `source` is a string with code that a macro reads: `#[serde(default = "make")]`, and not `#[path = "made.rs"]` or `include!("made.rs")`.
fn is_code(source: &str, tokens: &[Token], at: usize) -> bool {
    if !matches!(tokens[at].kind, TokenKind::Str | TokenKind::RawStr) {
        return false;
    }
    let mut before = tokens[..at].iter().rev().filter(|token| !token.is_trivia()).map(|token| token.text(source));
    let first = [before.next(), before.next(), before.next()].map(Option::unwrap_or_default);
    !matches!(first, ["=", "path" | "doc", _] | ["(" | "[" | "{", "!", "include" | "include_str" | "include_bytes"])
}

/// Whether a token of `kind` is a comment or a string.
fn holds_text(kind: TokenKind) -> bool {
    use TokenKind::*;
    matches!(kind, LineComment | BlockComment | Str | RawStr | ByteStr | RawByteStr | CStr | RawCStr)
}

/// The macros of the standard library that are given code: expressions, patterns or items.
#[rustfmt::skip]
const TAKE_CODE: [&str; 24] = [
    "assert", "assert_eq", "assert_matches", "assert_ne", "dbg", "debug_assert", "debug_assert_eq", "debug_assert_matches",
    "debug_assert_ne", "eprint", "eprintln", "format", "format_args", "matches", "panic", "print", "println", "thread_local",
    "todo", "unimplemented", "unreachable", "vec", "write", "writeln",
];

/// Whether `name` is a macro of the standard library that is given code, which it hands on.
pub(crate) fn takes_code(name: &str) -> bool {
    TAKE_CODE.contains(&name)
}

/// `code` as a file of an edition has to hold it: with `r#` before each name that is a keyword there. A word that the
/// code uses as the keyword stays (`async move {`, `Box<dyn Any>`), and so does what an attribute or a macro that is not
/// the standard library's is given (`#[builder(async)]`), but for a path. The edition is asked for only when there is
/// such a name.
pub(crate) fn spelled(code: &str, edition: impl FnOnce() -> u16) -> Cow<'_, str> {
    let tokens: Vec<Token> = if raw_names::tokens(code).any(|name| raw_names::depends_on_edition(&code[name])) {
        lex(code).into_iter().filter(|token| !token.is_trivia()).collect()
    } else {
        return Cow::Borrowed(code);
    };
    let code_of = Code { code, tokens: &tokens };
    let names: Vec<&Token> = code_of.names();
    if names.is_empty() {
        return Cow::Borrowed(code);
    }
    let (edition, mut out, mut copied) = (edition(), String::with_capacity(code.len() + 2 * names.len()), 0);
    for name in names.into_iter().filter(|name| raw_names::is_keyword_in(name.text(code), edition)) {
        let start = name.range().start;
        out.push_str(&code[copied..start]);
        out.push_str("r#");
        copied = start;
    }
    out.push_str(&code[copied..]);
    Cow::Owned(out)
}

/// A text with its tokens, comments and spaces left out.
struct Code<'a> {
    code: &'a str,
    tokens: &'a [Token],
}

impl Code<'_> {
    /// The text of the token `ahead` places behind token `i` or, negative, before it; nothing past the ends.
    fn at(&self, i: usize, ahead: isize) -> &str {
        i.checked_add_signed(ahead).and_then(|i| self.tokens.get(i)).map_or("", |token| token.text(self.code))
    }

    /// Whether nothing is between token `i` and the next one.
    fn touches_next(&self, i: usize) -> bool {
        self.tokens.get(i + 1).is_some_and(|next| next.start == self.tokens[i].end)
    }

    /// The words that name something and are a keyword in some editions.
    fn names(&self) -> Vec<&Token> {
        // For each bracket still open, whether what is in it may be words of a macro or an attribute.
        let mut given = Vec::<bool>::new();
        let mut names = Vec::new();
        for (i, token) in self.tokens.iter().enumerate() {
            let text = token.text(self.code);
            match text {
                "(" | "[" | "{" => given.push(self.holds_words(i, given.last() == Some(&true))),
                ")" | "]" | "}" => drop(given.pop()),
                word if raw_names::depends_on_edition(word) && self.is_name(i, word, given.last() == Some(&true)) => names.push(token),
                _ => {}
            }
        }
        names
    }

    /// Whether the bracket at token `i` holds what an attribute or a macro (`select! {`, `macro_rules! list {`) is given,
    /// which can be words of its own. `outside`: the bracket around it does.
    fn holds_words(&self, i: usize, outside: bool) -> bool {
        let is_name = |back: usize| i.checked_sub(back).is_some_and(|i| matches!(self.tokens[i].kind, TokenKind::Ident | TokenKind::RawIdent));
        if self.at(i, -1) == "!" && is_name(2) && self.at(i, -2) != "yield" {
            return !TAKE_CODE.contains(&self.at(i, -2));
        }
        let attribute = self.at(i, 0) == "[" && (self.at(i, -1) == "#" || (self.at(i, -1) == "!" && self.at(i, -2) == "#"));
        outside || attribute || (is_name(1) && self.at(i, -2) == "!" && self.at(i, -3) == "macro_rules")
    }

    /// Whether the brace at token `i` holds the fields of a struct: `{ made: 1 }`, `{ made, .. }`, `{}`.
    fn holds_fields(&self, i: usize) -> bool {
        let (first, second) = (self.at(i, 1), self.at(i, 2));
        let is_name = self.tokens.get(i + 1).is_some_and(|token| matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent));
        first == "}" || (first == "." && second == ".") || (second == ":" && self.at(i, 3) != ":") || (is_name && matches!(second, "," | "}"))
    }

    /// Whether the word `word` at token `i` is a name there, by the tokens around it. `given`: a macro or an attribute has
    /// it, which can take the bare keyword for a word of its own.
    fn is_name(&self, i: usize, word: &str, given: bool) -> bool {
        let (prev, next) = (self.at(i, -1), self.at(i, 1));
        // `dyn ::std::any::Any` has a space.
        let after_colons = prev == ":" && self.at(i, -2) == ":" && self.touches_next(i - 1);
        if after_colons || (next == ":" && self.at(i, 2) == ":" && self.touches_next(i)) {
            return true;
        }
        if prev == "." {
            return word != "await";
        }
        if given || prev == "$" {
            return false;
        }
        if matches!(prev, "fn" | "mod" | "struct" | "enum" | "union" | "trait" | "type" | "let" | "use") {
            return true;
        }
        match next {
            "" | "," | ")" | "[" | "]" | "}" | ";" | "=" | ">" | "." | "+" | "-" | "*" | "/" | "%" | "&" | "^" | "!" | "@" => true,
            ":" => self.at(i, 2) != ":",
            "as" | "in" | "if" | "else" | "where" => true,
            "(" | "<" | "?" => word != "dyn",
            "|" => word != "async" && word != "dyn",
            // `gen { yield 1; }` makes a generator.
            "{" => {
                let is_type = matches!(prev, "for" | "impl" | "as") || (prev == ">" && self.at(i, -2) != "=");
                word == "gen" && (is_type || matches!(prev, "match" | "if" | "while" | "in") || self.holds_fields(i + 1))
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::protocol::path_to_uri;
    use serde_json::json;

    #[test]
    fn test_names_are_spelled_for_the_edition() {
        for (code, in_2024) in [
            ("use old::gen::make;\n", "use old::r#gen::make;\n"),
            ("use old::{gen, try::Go as Gone, r#type};", "use old::{r#gen, r#try::Go as Gone, r#type};"),
            ("gen(${1:gen}, ${2:n})$0", "r#gen(${1:r#gen}, ${2:n})$0"),
            ("gen", "r#gen"),
            ("self.rng.gen::<u8>() + rng\n    .gen() + x.async", "self.rng.r#gen::<u8>() + rng\n    .r#gen() + x.r#async"),
            ("fn gen(&self, try: u8) -> gen::Made { let async = 1; async + try as u8 }", "fn r#gen(&self, r#try: u8) -> r#gen::Made { let r#async = 1; r#async + r#try as u8 }"),
            ("Message { async: todo!(), kind, gen }", "Message { r#async: todo!(), kind, r#gen }"),
            ("match gen { old::Kind::Of(gen) if gen > 1 => gen, _ => 0 }", "match r#gen { old::Kind::Of(r#gen) if r#gen > 1 => r#gen, _ => 0 }"),
            ("impl old::dyn::Go for Box<dyn old::gen::Make + 'static> {}", "impl old::r#dyn::Go for Box<dyn old::r#gen::Make + 'static> {}"),
            ("mod gen {\n}\npub trait try {}", "mod r#gen {\n}\npub trait r#try {}"),
            ("select! { old::gen::make(), rng.gen() }", "select! { old::r#gen::make(), rng.r#gen() }"),
            ("vec![gen; try]; format!(\"{gen}\", gen = async)", "vec![r#gen; r#try]; format!(\"{gen}\", r#gen = r#async)"),
            ("select! { gen => assert!(matches!(gen, Of(gen) if go(gen))) }", "select! { gen => assert!(matches!(r#gen, Of(r#gen) if go(r#gen))) }"),
            ("let a = gen { made: 1 }; go(gen { made, .. }, gen {}, gen { ..a })", "let a = r#gen { made: 1 }; go(r#gen { made, .. }, r#gen {}, r#gen { ..a })"),
            ("impl old::Go for gen { fn go() -> gen { 1 } }", "impl old::Go for r#gen { fn go() -> r#gen { 1 } }"),
            ("match go() { _ => gen { made: 1 } }", "match go() { _ => r#gen { made: 1 } }"),
            ("vec ! [gen]; gen[0] + try[gen]", "vec ! [r#gen]; r#gen[0] + r#try[r#gen]"),
        ] {
            assert_eq!(spelled(code, || 2024), in_2024);
            assert_eq!(spelled(in_2024, || 2024), in_2024, "twice is once");
            assert_eq!(spelled(code, || 2015), code);
        }
        assert_eq!(spelled("old::gen::try::make", || 2021), "old::gen::r#try::make");
        assert!(matches!(spelled("generic::r#gen(tryout)", || panic!("there is nothing to spell")), Cow::Borrowed(_)));
    }

    #[test]
    fn test_what_is_no_name_stays() {
        for code in [
            "async fn go() -> Box<dyn Any + Send> { x.await?; async move { 1 }; async { 2 }; try { 3 } }",
            "let f = async || 1; let g = async |x| x; let h: &mut dyn ::std::any::Any = y;",
            "impl async Fn(u8), dyn for<'a> Fn(&'a u8), dyn 'a + Go, dyn ?Sized, Box<dyn (Go) + Send>, *mut dyn Go",
            "gen move { 1 }; async gen fn go() {} gen { 2 }",
            "let a = gen { yield 1; }; let b = gen { old::go(); }; for x in go(gen { yield made }) {}",
            "match go() { _ => gen { yield 1; } }",
            "// gen, async\n\"old::gen::make {gen}\" /* try */ 'gen: loop { break 'gen }",
            "#[builder(async, try)]\n#![go(gen)]\nselect! { async, (gen) => 1 }\nmacro_rules! list { ($gen:ident, async) => { $gen } }",
            "select ! { gen }",
        ] {
            assert_eq!(spelled(code, || 2024), code);
        }
        // `!(` negates and is no macro.
        assert_eq!(spelled("if !(gen) { go(gen) }", || 2024), "if !(r#gen) { go(r#gen) }");
    }

    #[test]
    fn test_an_answer_is_spelled_for_the_files_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let uri_of = |edition: &str, text: &str| {
            let package = dir.path().join(edition);
            std::fs::create_dir_all(package.join("src")).unwrap();
            std::fs::write(package.join("Cargo.toml"), format!("[package]\nname = \"of{edition}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n")).unwrap();
            std::fs::write(package.join("src/lib.rs"), text).unwrap();
            path_to_uri(&package.join("src/lib.rs").to_string_lossy())
        };
        let text = "// call\nlet s = \"{call}\"; call();\n";
        let (old, new) = (uri_of("2021", text), uri_of("2024", text));
        let edit = |line: u32, column: u32, text: &str| json!({ "range": { "start": { "line": line, "character": column }, "end": { "line": line, "character": column + 4 } }, "newText": text });
        let edits = |[comment, string, code]: [&str; 3]| json!([edit(0, 3, comment), edit(1, 10, string), edit(1, 18, code)]);
        let spell = |method: &str, mut answer: Value| {
            spell_answer(method, &json!({ "params": { "textDocument": { "uri": new } } }), &mut answer, &OverlayManager::new(), &|_| Vec::new());
            answer
        };
        // The comment and the string have the bare name, whatever the edition.
        let renamed = spell("textDocument/rename", json!({ "changes": { old.clone(): edits(["gen"; 3]), new.clone(): edits(["gen"; 3]) } }));
        assert_eq!(renamed["changes"][&old], edits(["gen"; 3]));
        assert_eq!(renamed["changes"][&new], edits(["gen", "gen", "r#gen"]));
        let renamed = spell("textDocument/rename", json!({ "changes": { old.clone(): edits(["r#type"; 3]) } }));
        assert_eq!(renamed["changes"][&old], edits(["type", "type", "r#type"]));
        // A title stays, and an edit is spelled for the file it names.
        let action = |text: &str| {
            let of = |uri: &str, text: &str| json!({ "textDocument": { "uri": uri }, "edits": [edit(1, 18, text)] });
            json!([{ "title": "Import `gen`", "edit": { "documentChanges": [of(&new, text), of(&old, "gen")] } }])
        };
        assert_eq!(spell("textDocument/codeAction", action("gen")), action("r#gen"));
        // The edits of a hint are the asked file's; a hover has none.
        let hint = |text: &str| json!([{ "label": ": gen", "textEdits": [edit(1, 18, text)] }]);
        assert_eq!(spell("textDocument/inlayHint", hint(": gen")), hint(": r#gen"));
        assert_eq!(spell("textDocument/hover", hint(": gen")), hint(": gen"));
        // A file that a crate of 2024 compiles too.
        let mut renamed = json!({ "changes": { old.clone(): edits(["gen"; 3]) } });
        let roots = [&old, &new].map(|uri| PathBuf::from(uri_to_path(uri)));
        spell_answer("textDocument/rename", &json!({}), &mut renamed, &OverlayManager::new(), &|_| roots.to_vec());
        assert_eq!(renamed["changes"][&old], edits(["gen", "gen", "r#gen"]));
    }
}
