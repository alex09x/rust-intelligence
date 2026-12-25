/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! Questions about a text that is being edited: an engine that has read the texts before it answers like a new one.

use std::fs;
use std::path::Path;

use ridx_format::WorkspaceIndex;
use ridx_syntax::TokenKind;

use crate::overlay::OverlayManager;

use super::query::{Cand, LiveDb, LiveTy};
use super::query_level::ModuleLevel;
use super::query_name::NameTarget;
use super::query_path::BehindPath;
use super::query_tests::setup_tiny_workspace;

/// Saved after the items of the tiny workspace.
const SAVED: &str = r#"
pub mod shapes {
    pub struct Square(pub u32, u8);
    pub struct Circle { pub radius: u64 }
    impl Circle {
        pub fn area(&self) -> u64 { self.radius * 3 }
        fn hidden(&self) {}
    }
    pub trait Named { fn name(&self) -> u16; }
    impl Named for Square { fn name(&self) -> u16 { 1 } }
}
macro_rules! pass { ($e:expr) => { $e }; }
pub fn above() -> usize { 1 }
pub fn below(circle: shapes::Circle, square: shapes::Square) -> u64 {
    use shapes::Named;
    let area = circle.area();
    let name = square.name();
    let side = pass!(square.0);
    let mode = Mode::Fast;
    area
}
pub mod late {
    use super::shapes::Circle;
    pub struct Holder<T> { pub held: T }
    impl<T> Holder<T> { pub fn held(&self) -> &T { &self.held } }
    pub fn deep(holder: Holder<Circle>) {
        let held = holder.held();
        let area = held.area();
    }
}
"#;

/// Each is made in the text the one before it left.
const EDITS: [(&str, &str); 15] = [
    ("{ 1 }\npub fn below", "{ let q = (1, [2, 3], 4); let r = q; 1 }\npub fn below"),
    ("    let name", "\n\n    let name"),
    ("circle: shapes", "circle: /* round */ shapes"),
    ("\npub mod shapes {", "\npub struct Added { pub added: i8 }\npub mod shapes {"),
    ("{ let q = (1, [2, 3], 4); let r = q; 1 }", "{ 1 }"),
    ("    area\n}", "    circle.\n}"),
    ("    circle.\n}", "    circle..area();\n    return circle.;\n}"),
    ("radius: u64", "radius: Added"),
    ("pub struct Added { pub added: i8 }", "pub struct Other { pub other: u8 }"),
    ("radius: Added", "radius: super::Other"),
    ("        fn hidden(&self) {}", "        pub fn hidden(&self) -> i32 { 1 }\n        pub fn more(&self) {}"),
    ("    pub struct Square(pub u32, u8);\n    pub struct Circle { pub radius: super::Other }", "    pub struct Circle { pub radius: u64 }\n    pub struct Square(pub u32, u8);"),
    ("pub mod late {", "pub mod last {"),
    ("macro_rules! pass { ($e:expr) => { $e }; }", "macro_rules! pass { ($e:expr) => { Counter::new(1) }; }"),
    ("    impl Named for Square { fn name(&self) -> u16 { 1 } }\n", ""),
];

#[derive(Debug, PartialEq)]
enum Answer {
    Name(Option<LiveTy>, Option<Vec<Option<NameTarget>>>),
    Members(Vec<Cand>),
    Behind(BehindPath),
    Level(Option<ModuleLevel>),
}

/// What is known at each name of `text`, and what can follow each of its dots and paths, each with its place.
fn answers(live: &mut LiveDb, ws: &WorkspaceIndex, file: &Path, open: &OverlayManager, text: &str) -> Vec<(String, Answer)> {
    let mut answers = Vec::new();
    for token in ridx_syntax::lex(text) {
        let (start, end) = (token.start, token.end);
        let answer = match token.kind {
            TokenKind::Ident => Answer::Name(live.type_at(ws, file, start, Some(open)), live.name_targets(ws, file, &[start], Some(open))),
            TokenKind::Dot => Answer::Members(live.dot_candidates(ws, file, end, Some(open))),
            TokenKind::Colon => Answer::Behind(live.names_behind(ws, file, end, Some(open))),
            TokenKind::LBrace => Answer::Level(live.module_level(ws, file, end, Some(open))),
            _ => continue,
        };
        answers.push((format!("{start} {}", token.text(text)), answer));
    }
    answers
}

#[test]
fn an_engine_that_knows_other_texts_answers_like_a_new_one() {
    let (_dir, lib_rs, ws) = setup_tiny_workspace();
    let text = fs::read_to_string(&lib_rs).unwrap() + SAVED;
    fs::write(&lib_rs, &text).unwrap();
    let path = lib_rs.to_str().unwrap();
    let mut open = OverlayManager::new();
    open.open_with_provenance(&format!("file://{path}"), path, 1, text.clone(), true);

    let mut live = LiveDb::new();
    let first = answers(&mut live, &ws, &lib_rs, &open, &text);
    let known = first.iter().filter(|(_, answer)| matches!(answer, Answer::Name(Some(_), _))).count();
    assert!(known > 40, "{known} types in {first:#?}");
    let mut texts = vec![text];
    for (old, new) in EDITS {
        let text = texts.last().unwrap();
        assert_eq!(text.matches(old).count(), 1, "{old}");
        texts.push(text.replace(old, new));
    }
    // There and back: the last text is the one on disk.
    for (version, text) in texts[1..].iter().chain(texts.iter().rev().skip(1)).enumerate() {
        open.update(path, version as i32 + 2, text.clone());
        let (known, new) = (answers(&mut live, &ws, &lib_rs, &open, text), answers(&mut LiveDb::new(), &ws, &lib_rs, &open, text));
        for (known, new) in known.iter().zip(&new) {
            assert_eq!(known, new, "in\n{text}");
        }
    }
    assert_eq!(answers(&mut live, &ws, &lib_rs, &open, &texts[0]), first, "after all edits are undone");
}
