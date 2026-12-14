/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! `ridx/expandMacro`: a `macro_rules!` call expanded fully, or nothing.

use super::*;
use ridx_format::{IndexWriter, RawDefinition};

/// prod-code, m=20257: a macro in a parameter's type, expanded as source; one that calls a macro again is not.
#[test]
fn test_a_macro_call_is_expanded_fully_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let lib = root.join("src/lib.rs");
    let doc = "macro_rules! my_ty {\n    () => { u32 };\n}\nmacro_rules! outer {\n    () => { my_ty!() };\n}\npub fn f(x: my_ty!()) -> u32 {\n    x\n}\npub fn g(x: outer!()) -> u32 {\n    x\n}\n";
    std::fs::write(&lib, doc).unwrap();
    let mut w = IndexWriter::new("w", "0.1.0");
    for (i, (name, line)) in [("my_ty", 1), ("outer", 4)].into_iter().enumerate() {
        w.add_definition(RawDefinition {
            def_id: i as u32 + 1,
            kind: DefKind::Macro,
            visibility: 0,
            is_macro_expansion: false,
            file: lib.to_string_lossy().to_string(),
            name: name.to_string(),
            start_line: line,
            start_col: 14,
            end_line: line,
            end_col: 14 + name.len() as u32,
            path: name.to_string(),
            signature: None,
        });
    }
    let shard = root.join("w.ridx");
    w.write_to(&mut std::fs::File::create(&shard).unwrap()).unwrap();
    let ws = WorkspaceIndex::open(&shard).unwrap();
    let file = lib.to_string_lossy().to_string();
    let at = doc.find("my_ty!()) -> u32").unwrap();
    assert_eq!(expand_macro_at(doc, &file, at, &ws, false), Some(("my_ty".to_string(), "u32".to_string())));
    assert_eq!(expand_macro_at(doc, &file, doc.find("outer!()) ").unwrap(), &ws, false), None, "it calls a macro again");
    assert_eq!(expand_macro_at(doc, &file, doc.find("x\n}\npub fn g").unwrap(), &ws, false), None, "no macro call there");
}

/// A file `doc` with the `macro_rules!` macros `defs` (name, 1-based line of `macro_rules!`) indexed.
fn indexed(doc: &str, defs: &[(&str, u32)]) -> (tempfile::TempDir, String, WorkspaceIndex) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let lib = root.join("src/lib.rs");
    std::fs::write(&lib, doc).unwrap();
    let mut w = IndexWriter::new("w", "0.1.0");
    for (i, (name, line)) in defs.iter().enumerate() {
        w.add_definition(RawDefinition {
            def_id: i as u32 + 1,
            kind: DefKind::Macro,
            visibility: 0,
            is_macro_expansion: false,
            file: lib.to_string_lossy().to_string(),
            name: name.to_string(),
            start_line: *line,
            start_col: 14,
            end_line: *line,
            end_col: 14 + name.len() as u32,
            path: name.to_string(),
            signature: None,
        });
    }
    let shard = root.join("w.ridx");
    w.write_to(&mut std::fs::File::create(&shard).unwrap()).unwrap();
    let ws = WorkspaceIndex::open(&shard).unwrap();
    (dir, lib.to_string_lossy().to_string(), ws)
}

/// Review of d2cb318a: a call found by the syntax tree, a name the standard library also uses, completeness told by
/// the call syntax, an `expr` fragment not rendered as text.
#[test]
fn test_the_expansion_is_faithful_or_none() {
    let doc = "macro_rules! value {\n    () => { 1u8 };\n}\nmacro_rules! println {\n    () => { 3u8 };\n}\nmacro_rules! ne {\n    () => { 1 != 2 };\n}\nmacro_rules! raw {\n    () => { r#value!() };\n}\nmacro_rules! twice {\n    ($x:expr) => { $x * 2 };\n}\npub fn f() -> u8 {\n    value /* gap */ !() + println!()\n}\n";
    let (_d, file, ws) = indexed(doc, &[("value", 1), ("println", 4), ("ne", 7), ("raw", 10), ("twice", 13)]);
    let at = |s: &str| expand_macro_at(doc, &file, doc.rfind(s).unwrap(), &ws, false);
    assert_eq!(at("value /*"), Some(("value".to_string(), "1u8".to_string())));
    assert_eq!(at("println!()"), Some(("println".to_string(), "3u8".to_string())), "the workspace's own println");
    let calls = |name: &str, args: &str| {
        let d = format!("{doc}pub fn g() {{ let _ = {name}!({args}); }}\n");
        let (_d, file, ws) = indexed(&d, &[("value", 1), ("println", 4), ("ne", 7), ("raw", 10), ("twice", 13)]);
        expand_macro_at(&d, &file, d.rfind(&format!("{name}!")).unwrap(), &ws, false)
    };
    assert_eq!(calls("ne", ""), Some(("ne".to_string(), "1 != 2".to_string())), "`!=` is no call");
    assert_eq!(calls("raw", ""), None, "it calls `r#value!` again");
    assert_eq!(calls("twice", "1 + 2"), None, "an `expr` fragment");
}

/// Review of 94c450dc: a `ty` fragment is one node where it goes, as an `expr` one is; a qualified call is only the
/// macro the index resolved it to; arguments not closed by their delimiter are no call; the path's head is read from
/// its tokens.
#[test]
fn test_fragments_paths_and_unclosed_arguments() {
    let defs = "macro_rules! borrowed {\n    ($t:ty) => { &'static $t };\n}\nmacro_rules! id {\n    ($x:tt) => { $x };\n}\nmacro_rules! println {\n    () => { 3u8 };\n}\n";
    let expand = |body: &str, at: &str| {
        let d = format!("{defs}{body}");
        let (_d, file, ws) = indexed(&d, &[("borrowed", 1), ("id", 4), ("println", 7)]);
        expand_macro_at(&d, &file, d.rfind(at).unwrap(), &ws, false)
    };
    assert_eq!(expand("pub fn g() -> u8 { id!(12) }\n", "id!"), Some(("id".to_string(), "12".to_string())));
    assert_eq!(expand("pub fn g() { let _: borrowed!(dyn std::fmt::Debug + Send) = &1; }\n", "borrowed!"), None, "a `ty` fragment");
    assert_eq!(expand("pub fn g() { std::println!(\"S\"); }\n", "println!"), None, "the standard library's, by its path");
    for body in ["pub fn g() -> u8 { id!(12\n", "pub fn g() -> u8 { id!(\u{e9}\n", "pub fn g() -> u8 { id!(\n"] {
        assert_eq!(expand(body, "id!"), None, "{body}");
    }
    let (_d, file, ws) = indexed(defs, &[]);
    assert_ne!(super::crate_prefix(&ws, &file, "", "crate::", Some("dep")).as_deref(), Some("::crate"), "`crate /* c */ ::` is `crate::`");
}

/// Review of 29b77abe: a literal fragment may be `-2i32`, taken whole; a same-named macro not in scope is not the call's;
/// delimiters must nest; a transcriber's `$x: u32` and `$t::MAX` are no fragments.
#[test]
fn test_scope_nesting_and_matcher_fragments() {
    let defs = "macro_rules! abs {\n    ($x:literal) => { $x.abs() };\n}\nmod hidden {\n    macro_rules! println {\n        () => { 3u8 };\n    }\n}\nmacro_rules! ignore {\n    ($x:tt) => { 1u8 };\n}\nmacro_rules! decl {\n    ($x:ident) => { let $x: u32 = 0; };\n}\nmacro_rules! max {\n    ($t:ident) => { $t::MAX };\n}\n";
    let expand = |body: &str, at: &str| {
        let d = format!("{defs}{body}");
        let (_d, file, ws) = indexed(&d, &[("abs", 1), ("println", 5), ("ignore", 9), ("decl", 12), ("max", 15)]);
        expand_macro_at(&d, &file, d.rfind(at).unwrap(), &ws, false)
    };
    assert_eq!(expand("pub fn g() -> i32 { abs!(-2i32) }\n", "abs!"), None, "a literal fragment");
    assert_eq!(expand("pub fn g() { println!(\"S\"); }\n", "println!"), None, "the module's macro is not in scope");
    assert_eq!(expand("pub fn g() -> u8 { ignore!({[(])}) }\n", "ignore!"), None, "crossed delimiters");
    assert_eq!(expand("pub fn g() { decl!(a); }\n", "decl!"), Some(("decl".to_string(), "let a: u32 = 0;".to_string())));
    assert_eq!(expand("pub fn g() -> u8 { max!(u8) }\n", "max!"), Some(("max".to_string(), "u8::MAX".to_string())));
}

/// Review of b40e1834: a nearer definition of the name may shadow the file's, a `cfg` may compile one out.
#[test]
fn test_the_fallback_takes_only_an_unshadowed_ungated_definition() {
    let expand = |d: &str| {
        let (_d, file, ws) = indexed(d, &[]);
        expand_macro_at(d, &file, d.rfind("m!").unwrap(), &ws, false)
    };
    assert_eq!(expand("macro_rules! m {\n    () => { 1u8 };\n}\npub fn g() -> u8 { m!() }\n"), Some(("m".to_string(), "1u8".to_string())));
    // Issue #41: textual scope picks among definitions of the name, as the compiler does.
    assert_eq!(
        expand("macro_rules! m {\n    () => { 1u8 };\n}\npub fn g() -> u8 {\n    macro_rules! m {\n        () => { 2u8 };\n    }\n    m!()\n}\n"),
        Some(("m".to_string(), "2u8".to_string())),
        "shadowed in the block: the block's"
    );
    assert_eq!(
        expand("macro_rules! m {\n    () => { 1u8 };\n}\npub fn g() -> u8 {\n    let x = m!();\n    macro_rules! m {\n        () => { 2u8 };\n    }\n    x\n}\n"),
        Some(("m".to_string(), "1u8".to_string())),
        "the block's comes after the call"
    );
    assert_eq!(
        expand("macro_rules! m {\n    () => { 1u8 };\n}\npub fn h() {\n    macro_rules! m {\n        () => { 2u8 };\n    }\n}\npub fn g() -> u8 { m!() }\n"),
        Some(("m".to_string(), "1u8".to_string())),
        "another function's is not seen"
    );
    assert_eq!(expand("pub fn h() {\n    macro_rules! m {\n        () => { 2u8 };\n    }\n}\npub fn g() -> u8 { m!() }\n"), None, "none in scope");
    assert_eq!(
        expand("macro_rules! m {\n    () => { 1u8 };\n}\npub fn g() -> u8 {\n    #[cfg(any())]\n    macro_rules! m {\n        () => { 2u8 };\n    }\n    m!()\n}\n"),
        None,
        "a `cfg` on one of them"
    );
    assert_eq!(expand("#[cfg(any())]\nmacro_rules! m {\n    () => { 2u8 };\n}\npub fn g() -> u8 { m!() }\n"), None, "compiled out");
    // Review of efa9c5e3: a comment in the attribute, trivia between `#` and `[`.
    for attr in ["#[ /*c*/ cfg(any())]", "# [cfg(any())]", "# /* c */ [cfg(any())]"] {
        let doc = format!("macro_rules! m {{\n    () => {{ 1u8 }};\n}}\npub fn g() -> u8 {{\n    {attr}\n    macro_rules! m {{\n        () => {{ 2u8 }};\n    }}\n    m!()\n}}\n");
        assert_eq!(expand(&doc), None, "{attr}");
    }
}

/// `doc` with the macro `m` declared at `def` (1-based line, column) and the call `m!` at `call` resolved to it.
fn resolved(doc: &str, def: (u32, u32), call: (u32, u32)) -> Option<(String, String)> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let lib = root.join("src/lib.rs");
    std::fs::write(&lib, doc).unwrap();
    let file = lib.to_string_lossy().to_string();
    let mut w = IndexWriter::new("w", "0.1.0");
    w.add_definition(RawDefinition {
        def_id: 1,
        kind: DefKind::Macro,
        visibility: 0,
        is_macro_expansion: false,
        file: file.clone(),
        name: "m".to_string(),
        start_line: def.0,
        start_col: def.1,
        end_line: def.0,
        end_col: def.1 + 1,
        path: "w::m".to_string(),
        signature: None,
    });
    w.add_reference(ridx_format::RawReference {
        file: file.clone(),
        start_line: call.0,
        start_col: call.1,
        end_line: call.0,
        end_col: call.1 + 1,
        target_def_id: Some(1),
        target_path: "w::m".to_string(),
        target_unit: None,
        target_file: Some(file.clone()),
        target_line: def.0,
        target_col: def.1,
        kind: DefKind::Macro,
        is_write: false,
        is_macro_expansion: false,
    });
    w.add_file_hash(&file, ridx_format::normalized_source_hash(doc.as_bytes()));
    let shard = root.join("w.ridx");
    w.write_to(&mut std::fs::File::create(&shard).unwrap()).unwrap();
    let ws = WorkspaceIndex::open(&shard).unwrap();
    expand_macro_at(doc, &file, doc.rfind("m!").unwrap(), &ws, false)
}

/// Review of ced3cb20: the index's edge names its definition by line and column, a header across lines too; without
/// one, a `#[macro_use]` module or an item macro may bind another `m` before the call; a module named as the defining
/// crate is no extern crate.
#[test]
fn test_the_recorded_definition_and_what_may_rebind_a_name() {
    let pad = " ".repeat(40);
    let doc = format!("macro_rules! m {{ () => {{ 1u8 }}; }}\n{pad}macro_rules! m {{ () => {{ 2u8 }}; }}\npub fn g() -> u8 {{ m!() }}\n");
    assert_eq!(resolved(&doc, (2, 54), (3, 20)), Some(("m".to_string(), "2u8".to_string())), "the target line's own definition");
    assert_eq!(resolved(&doc, (2, 41), (3, 20)), Some(("m".to_string(), "2u8".to_string())), "by its `macro_rules`");
    let doc = "macro_rules! m { () => { 1u8 }; }\nmacro_rules!\n    m { () => { 2u8 }; }\npub fn g() -> u8 { m!() }\n";
    assert_eq!(resolved(doc, (3, 5), (4, 20)), Some(("m".to_string(), "2u8".to_string())), "a name on the header's next line");
    assert_eq!(resolved(doc, (2, 7), (4, 20)), None, "no definition there");
    let expand = |d: &str| {
        let (_d, file, ws) = indexed(d, &[]);
        expand_macro_at(d, &file, d.rfind("m!").unwrap(), &ws, false)
    };
    let root = "macro_rules! m {\n    () => { 1u8 };\n}\n";
    assert_eq!(expand(&format!("{root}#[macro_use]\nmod defs;\npub fn g() -> u8 {{ m!() }}\n")), None, "macro_use");
    assert_eq!(expand(&format!("{root}make!();\npub fn g() -> u8 {{ m!() }}\n")), None, "an item macro");
    assert_eq!(expand(&format!("{root}pub fn g() -> u8 {{\n    make!();\n    m!()\n}}\n")), None, "a statement macro");
    assert_eq!(expand(&format!("{root}pub fn h() {{ make!(); }}\npub fn g() -> u8 {{ m!() }}\n")), Some(("m".to_string(), "1u8".to_string())), "another block's");
    let (_d, file, ws) = indexed("", &[]);
    assert_eq!(super::crate_prefix(&ws, &file, "mod dep { pub use actual::m; }\n", "dep::", Some("dep")), None);
    assert_eq!(super::crate_prefix(&ws, &file, "", "dep::", Some("dep")).as_deref(), Some("::dep"));
}

/// Issue #41: an `expr` fragment keeps its argument one operand, which the text keeps for an argument that is one
/// already; and with buffers edited, the definition of this very buffer answers, as edited, never the saved one.
#[test]
fn test_an_expr_fragment_and_an_edited_buffer() {
    let saved = "macro_rules! choose {\n    ($x:expr) => { $x + 10 };\n}\npub fn g() -> u32 { choose!(1) }\n";
    let (_d, file, ws) = indexed(saved, &[("choose", 1)]);
    let at = |d: &str| d.rfind("choose!").unwrap();
    assert_eq!(expand_macro_at(saved, &file, at(saved), &ws, false), Some(("choose".to_string(), "1 + 10".to_string())));
    let grouped = saved.replace("choose!(1)", "choose!(1 + 2) * 3");
    assert_eq!(expand_macro_at(&grouped, &file, at(&grouped), &ws, false), None, "`1 + 2` is one operand only to the compiler");
    let bitand = saved.replace("choose!(1)", "choose!(a & b)");
    assert_eq!(expand_macro_at(&bitand, &file, at(&bitand), &ws, false), None, "`a & b` too (review of efa9c5e3)");
    use crate::lsp::editing::action_inline_macro_text::is_atomic;
    assert!(!is_atomic("a & b") && !is_atomic("a && b") && is_atomic("f(&a)") && is_atomic("1"));
    // ocr review of 4752ea2d: a block-like expression, and a comparison after a turbofish, are not whole.
    assert!(!is_atomic("if c { 1 } else { 2 }") && !is_atomic("match x { _ => 1 }") && !is_atomic("f::<u8>() > x"));
    assert!(is_atomic("f::<Vec<u8>>()") && is_atomic("g::<fn() -> u8>()") && is_atomic("iffy") && is_atomic("a.b::<T>()"));
    // prod-code #49: to expandMacro a block is one operand, `const { 7 }` of edition 2024 too, unless the expansion opens
    // with it; inlining a macro, whose text must compile wherever the call stands, still takes none.
    assert!(!is_atomic("const { 7 }") && !is_atomic("{ 7 }"));
    let block = saved.replace("choose!(1)", "choose!(const { 7 })");
    assert_eq!(expand_macro_at(&block, &file, at(&block), &ws, false), None, "`const {{ 7 }} + 10` ends a statement after the block");
    let alone =
        "macro_rules! same {\n    ($x:expr) => { $x };\n}\nmacro_rules! tail {\n    ($x:expr) => { 1 + $x };\n}\npub fn g() -> i32 { same!(const { 7 }) + tail!(unsafe { 2 }) }\n";
    let (_b, bfile, bws) = indexed(alone, &[("same", 1), ("tail", 4)]);
    let call = |s: &str| expand_macro_at(alone, &bfile, alone.find(s).unwrap(), &bws, false);
    assert_eq!(call("same!("), Some(("same".to_string(), "const { 7 }".to_string())));
    assert_eq!(call("tail!("), Some(("tail".to_string(), "1 + unsafe { 2 }".to_string())));
    // prod-code (m=26516): an `expr` in a type's array length, a `ty` that is a name.
    let more = "macro_rules! cap {\n    ($n:expr) => { [usize; $n] };\n}\nmacro_rules! identity {\n    ($ty:ty) => { ($ty, [u8; { let A = 1; A }]) };\n}\nconst N: usize = 2;\npub struct A;\npub fn f(_: cap!(N), _: identity!(A), _: identity!(dyn Fn() + Send)) {}\n";
    let (_m, mfile, mws) = indexed(more, &[("cap", 1), ("identity", 4)]);
    let call = |s: &str| expand_macro_at(more, &mfile, more.find(s).unwrap(), &mws, false);
    assert_eq!(call("cap!(N)"), Some(("cap".to_string(), "[usize; N]".to_string())));
    assert_eq!(call("identity!(A)"), Some(("identity".to_string(), "(A, [u8; {let A = 1; A }])".to_string())));
    assert_eq!(call("identity!(dyn"), None, "`dyn Fn() + Send` is not whole in the text");
    // ocr review of 497ad33f: the matcher's own parentheses bind what is inside them, `1 + 2`, not `(1 + 2)`.
    let wrapped = "macro_rules! m {\n    (($x:expr)) => { $x * 3 };\n}\npub fn g() -> u32 { m!((1 + 2)) + m!((4)) }\n";
    let (_w, wfile, wws) = indexed(wrapped, &[("m", 1)]);
    assert_eq!(expand_macro_at(wrapped, &wfile, wrapped.find("m!((1").unwrap(), &wws, false), None, "`(1 + 2) * 3` to the compiler");
    assert_eq!(expand_macro_at(wrapped, &wfile, wrapped.find("m!((4").unwrap(), &wws, false), Some(("m".to_string(), "4 * 3".to_string())));

    let edited = saved.replace("$x + 10", "$x + 71");
    assert_eq!(expand_macro_at(&edited, &file, at(&edited), &ws, true), Some(("choose".to_string(), "1 + 71".to_string())), "the buffer's definition");
}
